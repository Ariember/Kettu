// Mock host double tests (verifyLiveGit, verifyMultiRepo) plus isolated temp-dir real Git tests.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { log } from 'node:console'
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import os from 'node:os'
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
  let pushError
  let graphEmail = privateField
  const encodingCalls = []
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
  let mergeOptionsHandler
  let mergePrHandler
  let searchReferencesHandler
  let avatarUrlHandler
  let branchFixtures
  let sessionFixtures = []
  const avatarPngBase64 =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
  const avatarFetches = []
  let pushTagFixtures = []
  let incomingFixtures = []
  let pullError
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
  const service = new GitService(
    {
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
            case 'sessions.list':
              return sessionFixtures
            case 'git.branches':
              return (
                branchFixtures ?? {
                  branches: [
                    { name: 'main', current: true, oid, committedAt: 1000, worktree: null },
                    { name: 'feature', current: false, oid, committedAt: 2000, worktree: null },
                    {
                      name: 'busy',
                      current: false,
                      oid,
                      committedAt: 3000,
                      worktree: privateField,
                    },
                  ],
                  remoteBranches: [{ name: 'origin/feature', oid, committedAt: 1500 }],
                  remotes: [{ name: 'origin', url: privateField }],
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
                    authorEmail: graphEmail,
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
            case 'git.stashPop':
              return { status: current, log: privateField }
            case 'git.stashDrop':
              return { status: current, log: privateField }
            case 'git.discardChanges':
              return { status: current, log: privateField }
            case 'git.fetch':
              return { status: current, log: privateField }
            case 'git.pull':
              if (pullError) throw pullError
              return { status: current, log: privateField }
            case 'git.push':
              if (pushError) throw pushError
              return { status: current, log: privateField }
            case 'git.pushTags':
              return pushTagFixtures
            case 'git.publishBranch':
              return { status: current, log: privateField }
            case 'git.publish':
              return { status: current, log: privateField }
            case 'git.incoming':
              return incomingFixtures
            case 'git.commitMessage':
              return 'feat: update files token=hidden-secret'
            case 'git.pullRequestDraft':
              return {
                title: 'Draft title',
                body: 'Draft body token=hidden-secret',
                agent: 'codex',
                fallbackFrom: null,
              }
            case 'git.tools':
              return toolsState
            case 'git.currentPullRequest':
              return currentPr
            case 'git.createPullRequest':
              if (createPrHandler) return await createPrHandler(params)
              return assert.fail('Unexpected git.createPullRequest')
            case 'git.mergeOptions':
              if (mergeOptionsHandler) return await mergeOptionsHandler(params)
              return assert.fail('Unexpected git.mergeOptions')
            case 'git.mergePullRequest':
              if (mergePrHandler) return await mergePrHandler(params)
              return assert.fail('Unexpected git.mergePullRequest')
            case 'git.searchReferences':
              if (searchReferencesHandler) return await searchReferencesHandler(params)
              return { kind: 'ok', items: [] }
            case 'git.avatarUrl':
              if (avatarUrlHandler) return await avatarUrlHandler(params)
              return null
            case 'git.fileDiff':
              return { path: params.path, ...content }
            case 'files.setEncoding':
              encodingCalls.push(params)
              return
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
    },
    {
      writer: {
        async writeGitCommitMessage(root, context) {
          assert.equal(root, project)
          assert.equal(context.diff, 'native change')
          return 'native message token=hidden-secret'
        },
        async writeGitPullRequestDraft(root, context) {
          assert.equal(root, project)
          assert.equal(context.base, 'main')
          return { title: 'Native draft', body: 'token=hidden-secret' }
        },
      },
      avatarFetch: async (url, init) => {
        avatarFetches.push([url, init])
        return new Response(globalThis.Buffer.from(avatarPngBase64, 'base64'), {
          status: 200,
          headers: { 'content-type': 'image/png' },
        })
      },
    },
  )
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
  // Large diff with unified patch falls back to parsed hunk rows instead of bare 'large'.
  content = {
    tooLarge: true,
    patch: '--- a/new.txt\n+++ b/new.txt\n@@ -10,2 +10,2 @@\n keep\n-old line\n+new line\n',
  }
  const patched = await send(diff)
  assert.equal(patched.kind, 'text')
  assert.deepEqual(patched.rows, [
    [10, 10, 'keep'],
    [11, null, 'old line'],
    [null, 11, 'new line'],
  ])
  content = { oldText: 'unchanged\nbefore\n', newText: 'unchanged\nafter\n' }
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
  const restored = await load()
  const restoredVersion = token
  const view = { ...restored, version: restoredVersion, id: 7, project }
  await service.restoreGit({ view })
  assert.deepEqual(service.sleepGit().view, { id: 7, project, version: restoredVersion })
  assert.equal((await send({ ...diff, version: restoredVersion })).kind, 'text')
  const nativeMessage = {
    action: 'commitMessage',
    project,
    version: restoredVersion,
    paths: ['new.txt'],
  }
  const seed = {
    action: 'commitMessage',
    root: project,
    paths: nativeMessage.paths,
    context: { files: [], diff: 'native change', omitted: 0, recent: [], own: [] },
  }
  await service.restoreGit({ view, draft: { ...seed, token: token + 1 } })
  const generated = await send(nativeMessage)
  assert.match(generated.message, /^native message/)
  assert(!generated.message.includes('hidden-secret'))
  assert.equal(count('git.commitMessage'), 0)
  await send(nativeMessage)
  assert.equal(count('git.commitMessage'), 1)
  await service.restoreGit({ view, draft: { ...seed, token: token + 1, paths: ['other.txt'] } })
  await send(nativeMessage)
  assert.equal(count('git.commitMessage'), 2)
  await service.restoreGit({ view, draft: { ...seed, token: token + 2 } })
  await send({ ...diff, version: restoredVersion })
  await send(nativeMessage)
  assert.equal(count('git.commitMessage'), 3)
  await service.restoreGit({ view: { ...view, branches: [], stashes: [] } })
  await invalid({ ...change, version: restoredVersion })
  const applyRestored = {
    action: 'stashApply',
    project,
    version: restoredVersion,
    ref: 'stash@{0}',
    oid: stashOid,
  }
  await invalid(applyRestored)
  await service.restoreGit({
    view: { ...view, branches: ['feature'], stashes: [['stash@{0}', graphOid]] },
  })
  await invalid(applyRestored)
  for (const outdated of [
    { ...view, files: view.files.map((f) => ({ ...f, insertions: 999 })) },
    { ...view, oid: graphOid },
    { ...view, branch: 'different' },
    { ...view, files: view.files.map((f) => ({ ...f, path: 'different.txt' })) },
  ]) {
    await service.restoreGit({ view: outdated })
    assert.deepEqual(events.at(-1), [7, { action: 'changed', project, version: restoredVersion }])
    await invalid({ ...commit, version: restoredVersion })
    assert.equal(count('git.commitChanges'), 2)
  }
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

  // Worktree branch actions associate active sessions and rediscover archived Kettu worktrees
  // while refusing removed/external worktrees (never leaking privateField).
  const activeWtPath = `${project}/.kettu/worktrees/wt-active`
  const archivedWtPath = `${project}/.kettu/worktrees/wt-archived`
  const removedWtPath = `${project}/.kettu/worktrees/wt-removed`
  sessionFixtures = [
    {
      id: 'sess-active',
      projectPath: project,
      title: 'Active WT Session',
      parentId: null,
      origin: 'user',
      scratch: false,
      archivedAt: null,
      updatedAt: 500,
      prepared: false,
      worktree: {
        path: activeWtPath,
        branch: 'kettu/wt-active',
        base: 'main',
        state: 'ready',
      },
    },
    {
      id: 'sess-archived',
      projectPath: project,
      title: 'Archived WT Session',
      parentId: null,
      origin: 'user',
      scratch: false,
      archivedAt: 400,
      updatedAt: 400,
      prepared: false,
      worktree: {
        path: archivedWtPath,
        branch: 'kettu/wt-archived',
        base: 'main',
        state: 'ready',
      },
    },
    {
      id: 'sess-removed',
      projectPath: project,
      title: 'Removed WT Session',
      parentId: null,
      origin: 'user',
      scratch: false,
      archivedAt: null,
      updatedAt: 600,
      prepared: false,
      worktree: {
        path: removedWtPath,
        branch: 'kettu/wt-removed',
        base: 'main',
        state: 'removed',
      },
    },
  ]
  branchFixtures = {
    branches: [
      { name: 'main', current: true, oid, committedAt: 1000, worktree: null },
      { name: 'kettu/wt-active', current: false, oid, committedAt: 3000, worktree: activeWtPath },
      {
        name: 'kettu/wt-archived',
        current: false,
        oid,
        committedAt: 2500,
        worktree: archivedWtPath,
      },
      {
        name: 'kettu/wt-removed',
        current: false,
        oid,
        committedAt: 2000,
        worktree: removedWtPath,
      },
      { name: 'external/wt', current: false, oid, committedAt: 1800, worktree: privateField },
    ],
    remoteBranches: [],
    remotes: [{ name: 'origin', url: privateField }],
  }
  await load()
  const wtBranches = await send({ action: 'branches', project, version: token })
  const byBranchName = new Map(wtBranches.branches.map((b) => [b.name, b]))
  assert.deepEqual(byBranchName.get('kettu/wt-active')?.worktreeAction, {
    mode: 'actions',
    openSessionId: 'sess-active',
    openSessionTitle: 'Active WT Session',
    projectPath: project,
    worktreePath: activeWtPath,
    branch: 'kettu/wt-active',
  })
  assert.deepEqual(byBranchName.get('kettu/wt-archived')?.worktreeAction, {
    mode: 'actions',
    openSessionId: null,
    openSessionTitle: null,
    projectPath: project,
    worktreePath: archivedWtPath,
    branch: 'kettu/wt-archived',
  })
  assert.deepEqual(byBranchName.get('kettu/wt-removed')?.worktreeAction, {
    mode: 'jump',
    openSessionId: 'sess-removed',
    openSessionTitle: 'Removed WT Session',
  })
  assert.equal(byBranchName.get('external/wt')?.worktreeAction, undefined)

  const wsWtBranches = await send({ action: 'workspaceBranches', project })
  const wsByName = new Map(wsWtBranches.branches.map((b) => [b.name, b]))
  assert.equal(wsByName.get('kettu/wt-archived')?.worktreeAction?.mode, 'actions')
  assert.equal(wsByName.get('kettu/wt-archived')?.worktreeAction?.worktreePath, archivedWtPath)
  assert.equal(wsByName.get('external/wt')?.worktreeAction, undefined)
  branchFixtures = undefined
  sessionFixtures = []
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
  assert.deepEqual(extSnap.remote, {
    name: 'origin',
    provider: 'github',
    webUrl: 'https://github.com/octo/kettu',
    github: { owner: 'octo', repo: 'kettu' },
  })
  assert.deepEqual(extSnap.push, {
    kind: 'remote',
    remote: 'origin',
    branch: 'main',
    setUpstream: false,
    allowed: true,
  })
  assert.equal(extSnap.tracked, 1)
  assert.equal(extSnap.untracked, 1)

  // Unknown actions, missing confirmation on upstream-confirmed ops, and invalid args are rejected.
  for (const badAction of [
    { action: 'discard', project, version: extVer, confirmed: false, paths: ['new.txt'] },
    { action: 'discard', project, version: extVer, paths: ['new.txt'] },
    { action: 'discard', project, version: extVer, confirmed: true, paths: ['unmerged.txt'] },
    {
      action: 'stashDrop',
      project,
      version: extVer,
      confirmed: false,
      ref: 'stash@{0}',
      oid: stashOid,
    },
    { action: 'stashDrop', project, version: extVer, ref: 'stash@{0}', oid: stashOid },
    { action: 'publish', project, version: extVer, confirmed: true },
    { action: 'publishBranch', project, version: extVer, remote: 'origin' },
    { action: 'publishRepo', project, version: extVer, name: 'kettu', visibility: 'private' },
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

  // Stash list, push (no redundant confirmation required), apply, pop, and confirmed drop.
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
    message: 'token=hidden-secret',
    includeUntracked: false,
  })
  await invalid({
    action: 'stashApply',
    project,
    version: extVer,
    ref: 'stash@{0}',
    oid: otherStashOid,
  })
  assert.deepEqual(
    await send({
      action: 'stashPush',
      project,
      version: extVer,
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
      ref: 'stash@{0}',
      oid: stashOid,
    }),
    { code: 'operation_restricted' },
  )
  assert.equal(count('git.stashApply'), 0)

  // Stash apply, pop, and confirmed drop succeed when preflight matches current stash OID.
  stashList = [{ ...stashList[0], oid: stashOid }]
  await load()
  const stashVer2 = token
  await send({ action: 'stashes', project, version: stashVer2 })
  assert.deepEqual(
    await send({
      action: 'stashApply',
      project,
      version: stashVer2,
      ref: 'stash@{0}',
      oid: stashOid,
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.stashApply',
    { projectPath: project, ref: 'stash@{0}', oid: stashOid },
  ])

  const resumeRepo = await load()
  const resumeVersion = token
  const listedView = {
    ...resumeRepo,
    id: 7,
    project,
    version: resumeVersion,
    branches: ['feature'],
    stashes: [['stash@{0}', stashOid]],
  }
  await service.restoreGit({ view: listedView })
  assert.deepEqual(await send({ ...change, version: resumeVersion }), { kind: 'done' })
  await service.restoreGit({ view: listedView })
  assert.deepEqual(await send({ ...applyRestored, version: resumeVersion }), { kind: 'done' })

  await load()
  const stashPopVer = token
  await send({ action: 'stashes', project, version: stashPopVer })
  assert.deepEqual(
    await send({
      action: 'stashPop',
      project,
      version: stashPopVer,
      ref: 'stash@{0}',
      oid: stashOid,
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.stashPop',
    { projectPath: project, ref: 'stash@{0}', oid: stashOid },
  ])

  await load()
  const stashDropVer = token
  await send({ action: 'stashes', project, version: stashDropVer })
  await invalid({
    action: 'stashDrop',
    project,
    version: stashDropVer,
    ref: 'stash@{0}',
    oid: stashOid,
  })
  assert.deepEqual(
    await send({
      action: 'stashDrop',
      project,
      version: stashDropVer,
      confirmed: true,
      ref: 'stash@{0}',
      oid: stashOid,
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.stashDrop',
    { projectPath: project, ref: 'stash@{0}', oid: stashOid },
  ])

  // Confirmed discard supports entries and paths, and rejects drifted entries before executing.
  await load()
  const discardDriftVer = token
  changes[1].insertions = 99
  await assert.rejects(
    send({
      action: 'discard',
      project,
      version: discardDriftVer,
      confirmed: true,
      entries: [{ path: 'other.txt', status: 'modified' }],
    }),
    { code: 'operation_restricted' },
  )
  assert.equal(count('git.discardChanges'), 0)
  changes[1].insertions = 1

  await load()
  const discardEntriesVer = token
  assert.deepEqual(
    await send({
      action: 'discard',
      project,
      version: discardEntriesVer,
      confirmed: true,
      entries: [{ path: 'other.txt', status: 'modified' }],
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.discardChanges',
    { projectPath: project, entries: [{ path: 'other.txt', status: 'modified' }] },
  ])

  await load()
  const discardPathsVer = token
  assert.deepEqual(
    await send({
      action: 'discard',
      project,
      version: discardPathsVer,
      confirmed: true,
      paths: ['new.txt'],
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.discardChanges',
    { projectPath: project, entries: [{ path: 'new.txt', status: 'renamed' }] },
  ])

  // Branch creation and dirtyConflict recovery payload on switch and pull.
  await load()
  const createBranchVer = token
  await invalid({
    action: 'switch',
    project,
    version: createBranchVer,
    branch: '-bad',
    create: true,
  })
  assert.deepEqual(
    await send({
      action: 'switch',
      project,
      version: createBranchVer,
      branch: 'feat/new-ui',
      create: true,
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.switchBranch',
    { projectPath: project, branch: 'feat/new-ui', create: true },
  ])

  await load()
  const conflictSwitchVer = token
  await send({ action: 'branches', project, version: conflictSwitchVer })
  switchError = new Error(
    'error: Your local changes to the following files would be overwritten by checkout:\n' +
      '\tnew.txt\n' +
      '\t../escape.txt\n' +
      'Please commit your changes or stash them before you switch branches.\n' +
      privateField,
  )
  assert.deepEqual(
    await send({
      action: 'switch',
      project,
      version: conflictSwitchVer,
      branch: 'feature',
      create: false,
    }),
    { kind: 'dirtyConflict', files: ['new.txt'], mentionsUntracked: false },
  )
  switchError = undefined

  // Commit message AI generation & incoming commits projection.
  await load()
  const utilVer = token
  const generatedMsg = await send({
    action: 'commitMessage',
    project,
    version: utilVer,
    paths: ['new.txt'],
  })
  assert.equal(typeof generatedMsg.message, 'string')
  assert.equal(generatedMsg.message.includes('hidden-secret'), false)
  incomingFixtures = [
    {
      oid: graphOid,
      subject: 'remote fix',
      authorName: 'Remote Dev',
      authorEmail: privateField,
      authoredAt: 1700000005000,
      pushed: true,
    },
  ]
  const incomingRes = await send({
    action: 'incoming',
    project,
    version: utilVer,
    from: 'upstream',
  })
  assert.equal(incomingRes.omitted, 0)
  assert.equal(incomingRes.commits.length, 1)
  assert.equal(incomingRes.commits[0].oid, graphOid)
  assert.equal(incomingRes.commits[0].subject, 'remote fix')
  assert.equal(incomingRes.commits[0].author, 'Remote Dev')
  assert.equal(incomingRes.commits[0].authorInitials, 'RD')
  assert.equal(typeof incomingRes.commits[0].authorPalette, 'number')
  assert.equal(incomingRes.commits[0].avatarKey, null)
  assert.equal(incomingRes.commits[0].authoredAt, 1700000005000)
  assert.equal(incomingRes.commits[0].pushed, true)
  assert.equal('authorEmail' in incomingRes.commits[0], false)

  // Remote fetch, pull (including dirtyConflict), pushTags, push (default/tags require confirm,
  // non-default untagged push runs directly), publishBranch, and publishRepo.
  await load()
  const fetchVer = token
  await invalid({ action: 'fetch', project, version: fetchVer, confirmed: false, remote: 'origin' })
  assert.deepEqual(await send({ action: 'fetch', project, version: fetchVer, remote: 'origin' }), {
    kind: 'done',
  })
  assert.deepEqual(calls.at(-1), ['git.fetch', { projectPath: project }])

  // Behind branch can pull (without redundant confirm), but cannot push (no force push).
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
  pullError = new Error(
    'error: The following untracked working tree files would be overwritten by merge:\n\tother.txt\n',
  )
  assert.deepEqual(
    await send({
      action: 'pull',
      project,
      version: syncVer,
      upstream: 'origin/main',
    }),
    { kind: 'dirtyConflict', files: ['other.txt'], mentionsUntracked: true },
  )
  pullError = undefined
  await load()
  const pullOkVer = token
  assert.deepEqual(
    await send({
      action: 'pull',
      project,
      version: pullOkVer,
      upstream: 'origin/main',
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), ['git.pull', { projectPath: project }])

  // Ahead-only default branch push strictly requires confirmed: true; non-default untagged does not.
  current = {
    ...remoteStatus,
    upstream: { name: 'origin/main', ahead: 2, behind: 0 },
  }
  await load()
  const pushVer = token
  await invalid({
    action: 'push',
    project,
    version: pushVer,
    remote: 'origin',
    branch: 'main',
  })
  pushTagFixtures = [
    { name: 'v1.0.0', oid, annotated: true },
    { name: '--bad', oid, annotated: false },
  ]
  const foundTags = await send({
    action: 'pushTags',
    project,
    version: pushVer,
    remote: 'origin',
    branch: 'main',
  })
  assert.deepEqual(foundTags, { tags: [{ name: 'v1.0.0', oid, annotated: true }] })
  assert.deepEqual(
    await send({
      action: 'push',
      project,
      version: pushVer,
      confirmed: true,
      remote: 'origin',
      branch: 'main',
      tags: ['v1.0.0'],
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.push',
    { projectPath: project, remote: 'origin', branch: 'main', tags: ['v1.0.0'] },
  ])

  // Non-default branch push without tags executes immediately; with tags still requires confirmation.
  current = {
    ...remoteStatus,
    head: { branch: 'feature', oid, detached: false },
    defaultBranch: 'main',
    upstream: { name: 'origin/feature', ahead: 1, behind: 0 },
    push: {
      kind: 'remote',
      remote: 'origin',
      branch: 'feature',
      setUpstream: false,
      github: { owner: 'octo', repo: 'kettu' },
    },
  }
  await load()
  const featPushVer = token
  await invalid({
    action: 'push',
    project,
    version: featPushVer,
    remote: 'origin',
    branch: 'feature',
    tags: ['v1.0.0'],
  })
  assert.deepEqual(
    await send({
      action: 'push',
      project,
      version: featPushVer,
      remote: 'origin',
      branch: 'feature',
    }),
    { kind: 'done' },
  )

  // Confirmed publishBranch (upstream === null) and publishRepo (push.kind === 'noRemote').
  current = {
    ...remoteStatus,
    head: { branch: 'feat/pub', oid, detached: false },
    upstream: null,
    push: {
      kind: 'remote',
      remote: 'origin',
      branch: 'feat/pub',
      setUpstream: true,
      github: { owner: 'octo', repo: 'kettu' },
    },
  }
  await load()
  const pubBranchVer = token
  assert.deepEqual(
    await send({
      action: 'publishBranch',
      project,
      version: pubBranchVer,
      confirmed: true,
      remote: 'origin',
      tags: ['v1.0.0'],
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.publishBranch',
    { projectPath: project, remote: 'origin', tags: ['v1.0.0'] },
  ])

  current = {
    ...remoteStatus,
    upstream: null,
    remote: null,
    push: { kind: 'noRemote' },
  }
  await load()
  const pubRepoVer = token
  assert.deepEqual(
    await send({
      action: 'publishRepo',
      project,
      version: pubRepoVer,
      confirmed: true,
      name: 'kettu-demo',
      visibility: 'private',
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.publish',
    { projectPath: project, name: 'kettu-demo', visibility: 'private' },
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
    gh: {
      state: 'signed-out',
      version: '2.60.0',
      account: privateField,
      invalidTokenVariable: 'GH_TOKEN',
    },
  }
  const signedOutView = await send({ action: 'pr', project, version: prVer })
  assert.deepEqual(signedOutView, {
    kind: 'toolUnavailable',
    provider: 'github',
    state: 'signedOut',
    loginCommand: 'gh auth login',
    invalidTokenVariable: 'GH_TOKEN',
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
  const prOpenStatus = await load()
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
    headOid: oid,
    author: { login: 'octocat', name: privateField, bot: false },
    review: 'approved',
    mergeable: 'clean',
    additions: 120,
    deletions: 15,
    changedFiles: 4,
    checks: {
      state: 'passing',
      unknown: false,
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
        {
          name: 'ci-build',
          outcome: 'passed',
          url: 'https://github.com/octo/kettu/actions/runs/42/job/1',
          startedAt: 3,
          completedAt: 4,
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
  assert.equal(prView.headOid, oid)
  assert.equal(prView.author, 'octocat')
  assert.equal(prView.canonicalUrl, 'https://github.com/octo/kettu/pull/42')
  assert.equal(prView.checks.runs.length, 2)
  assert.equal(prView.checks.runs[0].canonicalUrl, null)
  assert.equal(
    prView.checks.runs[1].canonicalUrl,
    'https://github.com/octo/kettu/actions/runs/42/job/1',
  )
  assert.equal('url' in prView, false)
  assert.equal('url' in prView.checks.runs[0], false)

  // PR mergeOptions and confirmed mergePr (including unknown_method fallback & MergeFailure).
  mergeOptionsHandler = async () => {
    const err = new Error('unknown')
    err.code = 'unknown_method'
    throw err
  }
  assert.deepEqual(await send({ action: 'mergeOptions', project, version: prOpenVer }), {
    kind: 'unsupported',
  })

  mergeOptionsHandler = async (params) => {
    assert.deepEqual(params, {
      projectPath: project,
      url: 'https://github.com/octo/kettu/pull/42',
    })
    return {
      url: 'https://github.com/octo/kettu/pull/42',
      headOid: oid,
      base: 'main',
      methods: ['squash', 'rebase'],
      defaultMethod: 'squash',
      blocker: null,
    }
  }
  assert.deepEqual(await send({ action: 'mergeOptions', project, version: prOpenVer }), {
    kind: 'options',
    headOid: oid,
    base: 'main',
    methods: ['squash', 'rebase'],
    defaultMethod: 'squash',
    blocker: null,
  })
  // Unconfirmed or unsupported method mergePr is rejected before touching host.
  await invalid({
    action: 'mergePr',
    project,
    version: prOpenVer,
    confirmed: false,
    headOid: oid,
    base: 'main',
    method: 'squash',
  })
  await assert.rejects(
    send({
      action: 'mergePr',
      project,
      version: prOpenVer,
      confirmed: true,
      headOid: oid,
      base: 'main',
      method: 'merge',
    }),
    { code: 'operation_restricted' },
  )
  // A wake does not make a network request. The next merge rechecks the URL,
  // base, head and available methods before the provider can be called.
  const mergeSeed = {
    url: prView.canonicalUrl,
    merge: { base: 'main', headOid: oid, methods: ['squash'] },
  }
  const restoreOpen = (openPr) =>
    service.restoreGit({ view: { ...prOpenStatus, project, version: prOpenVer, id: 7, openPr } })
  const confirmedMerge = {
    action: 'mergePr',
    project,
    version: prOpenVer,
    confirmed: true,
    headOid: oid,
    base: 'main',
    method: 'squash',
  }
  const oldCalls = count('git.currentPullRequest')
  const oldMerges = count('git.mergePullRequest')
  await restoreOpen({ ...mergeSeed, url: 'https://github.com/octo/kettu/pull/7' })
  assert.equal(count('git.currentPullRequest'), oldCalls)
  await assert.rejects(send(confirmedMerge), { code: 'operation_restricted' })
  assert.equal(count('git.currentPullRequest'), oldCalls + 1)
  await restoreOpen({ ...mergeSeed, merge: { ...mergeSeed.merge, headOid: graphOid } })
  await assert.rejects(send(confirmedMerge), { code: 'operation_restricted' })
  await restoreOpen(mergeSeed)
  await assert.rejects(send({ ...confirmedMerge, method: 'rebase' }), {
    code: 'operation_restricted',
  })
  assert.equal(count('git.mergePullRequest'), oldMerges)
  await restoreOpen(mergeSeed)

  // Structured MergeFailure maps cleanly to { kind: 'failed', reason, blocker }.
  mergePrHandler = async () => {
    const err = new Error('blocked ' + privateField)
    err.data = { reason: 'blocked', blocker: 'checksPending' }
    throw err
  }
  assert.deepEqual(
    await send({
      action: 'mergePr',
      project,
      version: prOpenVer,
      confirmed: true,
      headOid: oid,
      base: 'main',
      method: 'squash',
    }),
    { kind: 'failed', reason: 'blocked', blocker: 'checksPending' },
  )
  // Confirmed mergePr happy path returns sanitized merged PR.
  await load()
  const prMergeVer = token
  await send({ action: 'pr', project, version: prMergeVer })
  await send({ action: 'mergeOptions', project, version: prMergeVer })
  mergePrHandler = async (params) => {
    assert.deepEqual(params, {
      projectPath: project,
      url: 'https://github.com/octo/kettu/pull/42',
      headOid: oid,
      base: 'main',
      method: 'squash',
    })
    return { ...currentPr, state: 'merged', mergedAt: 100 }
  }
  const mergedResp = await send({
    action: 'mergePr',
    project,
    version: prMergeVer,
    confirmed: true,
    headOid: oid,
    base: 'main',
    method: 'squash',
  })
  assert.equal(mergedResp.kind, 'merged')
  assert.equal(mergedResp.pr.state, 'merged')
  assert.equal(mergedResp.pr.mergedAt, 100)
  mergeOptionsHandler = undefined
  mergePrHandler = undefined

  // git.pr host event forwards prChanged to the active row.
  await load()
  const prEvVer = token
  events.length = 0
  service.receive({ type: 'git.pr', projectPath: project, pr: null })
  assert.deepEqual(events, [[7, { action: 'prChanged', project, version: prEvVer, handle: null }]])

  currentPr = { ...currentPr, state: 'merged' }
  const mergedView = await send({ action: 'pr', project, version: prEvVer })
  assert.equal(mergedView.state, 'merged')
  assert.equal(mergedView.review, null)
  assert.deepEqual(mergedView.checks, {
    state: 'none',
    unknown: false,
    passed: 0,
    failed: 0,
    pending: 0,
    runs: [],
  })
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
  const readySnapshot = await load()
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

  // PR draft generation uses base choices and redacts secrets.
  const draftedPr = await send({ action: 'prDraft', project, version: readyVer, base: 'main' })
  assert.equal(draftedPr.title, 'Draft title')
  assert.equal(draftedPr.body.includes('hidden-secret'), false)
  assert.equal(draftedPr.agent, 'codex')
  await assert.rejects(
    send({ action: 'prDraft', project, version: readyVer, base: 'nonexistent' }),
    { code: 'operation_restricted' },
  )

  // A native draft must not turn rehydration into a new PR confirmation.
  await service.restoreGit({
    view: {
      ...readySnapshot,
      id: 7,
      project,
      version: readyVer,
      createPr: {
        expected: expectedTarget,
        bases: ['main', 'unlisted'],
        token: readyPr.confirmToken,
      },
    },
    draft: {
      action: 'prDraft',
      token: token + 1,
      root: project,
      base: 'main',
      context: { branch: current.head.branch, base: 'main', commits: [], files: [] },
    },
  })
  const nativeDraft = await send({ action: 'prDraft', project, version: readyVer, base: 'main' })
  assert.equal(nativeDraft.title, 'Native draft')
  assert(!nativeDraft.body.includes('hidden-secret'))
  await assert.rejects(send({ action: 'prDraft', project, version: readyVer, base: 'unlisted' }), {
    code: 'operation_restricted',
  })

  // Valid createPr passes upstream params and consumes single-use token when provided.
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
      head: 'feature',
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
      existing: true,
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
  assert.equal(createdResp.existing, true)
  assert.equal(createdResp.pr.number, 99)
  assert.equal(createdResp.pr.state, 'draft')
  assert.equal(createdResp.pr.canonicalUrl, 'https://github.com/octo/kettu/pull/99')
  assert.deepEqual(seenCreateParams, {
    projectPath: project,
    title: 'Add W19 PR support',
    body: 'Detailed summary',
    base: 'main',
    draft: true,
  })

  // Upstream auto-push-first: unpublished branch publishes first, ahead branch pushes first,
  // and neither requires redundant confirmed/confirmToken/expected fields.
  const publishCountBefore = count('git.publishBranch')
  current = {
    ...prReadyStatus,
    upstream: null,
    push: { ...prReadyStatus.push, setUpstream: true },
  }
  await load()
  const pubFirstVer = token
  const pubFirstNone = await send({ action: 'pr', project, version: pubFirstVer })
  assert.equal(pubFirstNone.kind, 'none')
  assert.equal(pubFirstNone.canCreate, true)
  assert.equal(pubFirstNone.pushesFirst, true)
  const pubFirstRes = await send({
    action: 'createPr',
    project,
    version: pubFirstVer,
    title: 'Publish and open PR',
    body: '',
    base: 'main',
    draft: false,
  })
  assert.equal(pubFirstRes.kind, 'created')
  assert.equal(count('git.publishBranch'), publishCountBefore + 1)

  const pushFirstCountBefore = count('git.push')
  current = {
    ...prReadyStatus,
    upstream: { name: 'origin/feature', ahead: 2, behind: 0 },
  }
  await load()
  const pushFirstVer = token
  const pushFirstNone = await send({ action: 'pr', project, version: pushFirstVer })
  assert.equal(pushFirstNone.pushesFirst, true)
  const pushFirstRes = await send({
    action: 'createPr',
    project,
    version: pushFirstVer,
    title: 'Push and open PR',
    body: '',
    base: 'main',
    draft: false,
  })
  assert.equal(pushFirstRes.kind, 'created')
  assert.equal(count('git.push'), pushFirstCountBefore + 1)
  current = prReadyStatus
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

  // git.avatarUrl: validates GitHub login, fetches allowlisted avatar into data URL, rejects non-allowlisted hosts.
  current = remoteStatus
  await load()
  await invalid({ action: 'avatarUrl', project, login: '-bad' })
  await invalid({ action: 'avatarUrl', project, login: 'bad/login' })
  avatarUrlHandler = async ({ login }) => {
    if (login === 'octocat') return 'https://avatars.githubusercontent.com/u/1?v=4'
    if (login === 'eviluser') return 'https://evil.example.test/avatar.png'
    return null
  }
  const avatarOk = await send({ action: 'avatarUrl', project, login: 'octocat' })
  assert.equal(avatarOk.login, 'octocat')
  assert.equal(avatarOk.avatar, `data:image/png;base64,${avatarPngBase64}`)
  assert.equal(avatarFetches.length, 1)
  assert.equal(avatarFetches[0][0], 'https://avatars.githubusercontent.com/u/1?v=4&s=64')
  const avatarBlocked = await send({ action: 'avatarUrl', project, login: 'eviluser' })
  assert.deepEqual(avatarBlocked, { login: 'eviluser', avatar: null })
  assert.equal(avatarFetches.length, 1)
  const avatarMissing = await send({ action: 'avatarUrl', project, login: 'ghost' })
  assert.deepEqual(avatarMissing, { login: 'ghost', avatar: null })
  avatarUrlHandler = undefined

  // git.searchReferences: enforces authorized project GitHub repos, caches recent empty query,
  // sanitizes URLs/titles, and propagates unavailable reasons cleanly.
  await invalid({ action: 'searchReferences', project, query: 'a'.repeat(121) })
  await invalid({ action: 'searchReferences', project, query: 'bad\0' })
  await invalid({ action: 'searchReferences', project, query: '', owner: '-bad', repo: 'kettu' })
  await assert.rejects(
    send({ action: 'searchReferences', project, query: '', owner: 'other', repo: 'unauthorized' }),
    { code: 'operation_restricted' },
  )
  let refSearchCalls = 0
  searchReferencesHandler = async ({ owner, repo, query }) => {
    refSearchCalls += 1
    assert.equal(owner, 'octo')
    assert.equal(repo, 'kettu')
    if (query === 'offline') {
      return { kind: 'unavailable', reason: 'gh-signed-out' }
    }
    return {
      kind: 'ok',
      items: [
        {
          kind: 'issue',
          owner: 'octo',
          repo: 'kettu',
          number: 10,
          title: 'Older issue',
          url: 'https://evil.example/' + privateField,
          state: 'open',
          updatedAt: 1000,
        },
        {
          kind: 'issue',
          owner: 'octo',
          repo: 'kettu',
          number: 11,
          title: 'Completed issue',
          url: 'https://github.com/octo/kettu/issues/11',
          state: 'completed',
          updatedAt: 1500,
        },
        {
          kind: 'issue',
          owner: 'octo',
          repo: 'kettu',
          number: 12,
          title: 'Not planned issue',
          url: 'https://github.com/octo/kettu/issues/12',
          state: 'not_planned',
          updatedAt: 1200,
        },
        {
          kind: 'issue',
          owner: 'octo',
          repo: 'kettu',
          number: 13,
          title: 'Invalid legacy issue state must be dropped',
          url: 'https://github.com/octo/kettu/issues/13',
          state: 'closed',
          updatedAt: 1800,
        },
        {
          kind: 'pull',
          owner: 'octo',
          repo: 'kettu',
          number: 42,
          title: 'Newer PR token=hidden-secret',
          url: 'https://github.com/octo/kettu/pull/42?secret=' + privateField,
          state: 'merged',
          updatedAt: 2000,
        },
      ],
    }
  }
  const refRecent1 = await send({ action: 'searchReferences', project, query: '' })
  assert.equal(refRecent1.kind, 'ok')
  assert.equal(refRecent1.partialFailure, false)
  assert.deepEqual(
    refRecent1.items.map((i) => [i.kind, i.number, i.url, i.state]),
    [
      ['pull', 42, 'https://github.com/octo/kettu/pull/42', 'merged'],
      ['issue', 11, 'https://github.com/octo/kettu/issues/11', 'completed'],
      ['issue', 12, 'https://github.com/octo/kettu/issues/12', 'not_planned'],
      ['issue', 10, 'https://github.com/octo/kettu/issues/10', 'open'],
    ],
  )
  assert.equal(refRecent1.items[0].title.includes('hidden-secret'), false)
  // Second empty query hits 60s recent cache without re-invoking host.
  const refRecent2 = await send({ action: 'searchReferences', project, query: '' })
  assert.equal(refRecent2.items.length, 4)
  assert.equal(refSearchCalls, 1)
  // Explicit query bypasses recent cache and maps unavailable reasons cleanly.
  const refFiltered = await send({
    action: 'searchReferences',
    project,
    owner: 'octo',
    repo: 'kettu',
    query: 'merge',
  })
  assert.equal(refFiltered.kind, 'ok')
  assert.equal(refSearchCalls, 2)
  const refUnavail = await send({ action: 'searchReferences', project, query: 'offline' })
  assert.deepEqual(refUnavail, { kind: 'unavailable', reason: 'gh-signed-out' })
  searchReferencesHandler = undefined

  // Sanitized, in-memory, paginated failure log: removes credentials/secrets/auth URLs while
  // keeping actionable diagnostics, scopes to (session, project, handle), and clears on success.
  current = {
    ...remoteStatus,
    head: { branch: 'feat/log-test', oid, detached: false },
    defaultBranch: 'main',
    upstream: { name: 'origin/feat/log-test', ahead: 1, behind: 0 },
    push: {
      kind: 'remote',
      remote: 'origin',
      github: { owner: 'octo', repo: 'kettu' },
      branch: 'feat/log-test',
      setUpstream: false,
    },
  }
  await load()
  const secretToken = 'ghp_1234567890abcdefghijklmnop'
  const rawFailureLines = [
    `fatal: unable to access 'https://alice@corp.com:${secretToken}@github.com/octo/kettu.git/': 403`,
    'Authorization: Bearer super-secret-jwt-token',
    'http.extraheader=Authorization: Basic dXNlcjpwYXNz',
    'GH_TOKEN=ghp_9999999999abcdefghijklmnop',
    '-----BEGIN OPENSSH PRIVATE KEY-----',
    'b3BlbnNzaC1rZXktdjEAAAAACm5vbmU=',
    '-----END OPENSSH PRIVATE KEY-----',
    ...Array.from({ length: 140 }, (_, i) => `remote: rejected line ${i + 1}`),
  ]
  pushError = new Error(rawFailureLines.join('\n'))
  await assert.rejects(
    send({
      action: 'push',
      project,
      version: token,
      remote: 'origin',
      branch: 'feat/log-test',
    }),
    { code: 'request_failed', message: 'request_failed' },
  )
  pushError = undefined
  await load()
  const logVer = token
  const logPage1 = await send({
    action: 'failureLog',
    project,
    version: logVer,
    offset: 0,
    limit: 60,
  })
  assert.equal(logPage1.hasLog, true)
  assert.equal(logPage1.operation, 'push')
  assert.equal(logPage1.lines.length, 60)
  assert.equal(logPage1.offset, 0)
  assert.equal(logPage1.nextOffset, 60)
  assert.equal(logPage1.hasMore, true)
  assert.equal(logPage1.truncated, false)
  const page1Joined = logPage1.lines.join('\n')
  assert.equal(page1Joined.includes(secretToken), false)
  assert.equal(page1Joined.includes('alice@corp.com'), false)
  assert.equal(page1Joined.includes('super-secret-jwt-token'), false)
  assert.equal(page1Joined.includes('dXNlcjpwYXNz'), false)
  assert.equal(page1Joined.includes('ghp_9999999999'), false)
  assert.equal(page1Joined.includes('b3BlbnNzaC1rZXktdjE'), false)
  assert.equal(page1Joined.includes('github.com/octo/kettu.git'), true)
  assert.equal(page1Joined.includes('remote: rejected line 1'), true)
  const logPage2 = await send({
    action: 'failureLog',
    project,
    version: logVer,
    offset: 60,
    limit: 200,
  })
  assert.equal(logPage2.hasLog, true)
  assert.equal(logPage2.hasMore, false)
  assert.equal(logPage1.lines.length + logPage2.lines.length, logPage1.totalLines)
  // Successful write clears stored failure log.
  await send({
    action: 'push',
    project,
    version: logVer,
    remote: 'origin',
    branch: 'feat/log-test',
  })
  await load()
  const clearedVer = token
  assert.deepEqual(
    await send({ action: 'failureLog', project, version: clearedVer, offset: 0, limit: 60 }),
    { hasLog: false },
  )

  // Default-branch PR guide metadata in buildPrNoneView.
  current = {
    ...remoteStatus,
    head: { branch: 'main', oid, detached: false },
    defaultBranch: 'main',
    upstream: { name: 'origin/main', ahead: 1, behind: 0 },
    changes: { staged: 1, unstaged: 0, untracked: 0, conflicted: 0, insertions: 2, deletions: 0 },
    commits: [
      { oid, subject: 'feat: add guided pr flow', pushed: false, authoredAt: 1700000000000 },
    ],
    push: {
      kind: 'remote',
      remote: 'origin',
      github: { owner: 'octo', repo: 'kettu' },
      branch: 'main',
      setUpstream: false,
    },
  }
  currentPr = null
  await load()
  let featureVer = token
  const guidedPr = await send({ action: 'pr', project, version: featureVer })
  assert.equal(guidedPr.kind, 'none')
  assert.equal(guidedPr.isDefaultBranch, true)
  assert.equal(guidedPr.canGuideDefault, true)
  assert.equal(guidedPr.committableCount, 1)
  assert.equal(guidedPr.aheadCount, 1)
  assert.equal(guidedPr.suggestedBranch, 'feat/add-guided-pr-flow')

  // Commit author avatars: capability-keyed fetch without leaking raw authorEmail over the wire.
  graphEmail = '12345+octocat@users.noreply.github.com'
  const graphWithAvatar = await send({
    action: 'graph',
    project,
    version: featureVer,
    limit: 20,
    skip: 0,
  })
  assert.equal(JSON.stringify(graphWithAvatar).includes(graphEmail), false)
  assert.equal(graphWithAvatar.commits[0].authorInitials, 'GA')
  assert.equal(typeof graphWithAvatar.commits[0].authorPalette, 'number')
  assert.match(graphWithAvatar.commits[0].avatarKey, /^[0-9a-f]{16}$/)
  const fetchesBeforeCommitAvatar = avatarFetches.length
  const commitAv = await send({
    action: 'commitAvatar',
    project,
    version: featureVer,
    key: graphWithAvatar.commits[0].avatarKey,
  })
  assert.equal(commitAv.key, graphWithAvatar.commits[0].avatarKey)
  assert.equal(commitAv.avatar, `data:image/png;base64,${avatarPngBase64}`)
  assert.equal(avatarFetches.length, fetchesBeforeCommitAvatar + 1)
  assert.equal(avatarFetches.at(-1)[0], 'https://avatars.githubusercontent.com/u/12345?s=64')
  const unknownAv = await send({
    action: 'commitAvatar',
    project,
    version: featureVer,
    key: '0000000000000000',
  })
  assert.deepEqual(unknownAv, { key: '0000000000000000', avatar: null })
  assert.equal(avatarFetches.length, fetchesBeforeCommitAvatar + 1)
  await invalid({ action: 'commitAvatar', project, version: featureVer, key: 'not-hex' })
  graphEmail = privateField

  // Status commits carry inline author metadata/avatarKey without leaking raw email,
  // and reuse cached graph/details author metadata across subsequent status reloads.
  current = {
    ...current,
    commits: [
      {
        oid,
        subject: 'feat: inline author commit',
        pushed: false,
        authoredAt: 1700000001000,
        authorName: 'Alice Wu',
        authorEmail: '67890+alicewu@users.noreply.github.com',
      },
      {
        oid: graphOid,
        subject: 'feat: cached graph author commit',
        pushed: true,
        authoredAt: 1700000002000,
      },
    ],
  }
  const statusWithAuthors = await load()
  const statusAuthorsVer = token
  assert.equal(
    JSON.stringify(statusWithAuthors).includes('alicewu@users.noreply.github.com'),
    false,
  )
  assert.equal(statusWithAuthors.commits[0].author, 'Alice Wu')
  assert.equal(statusWithAuthors.commits[0].authorInitials, 'AW')
  assert.equal(typeof statusWithAuthors.commits[0].authorPalette, 'number')
  assert.match(statusWithAuthors.commits[0].avatarKey, /^[0-9a-f]{16}$/)
  const inlineCommitAv = await send({
    action: 'commitAvatar',
    project,
    version: statusAuthorsVer,
    key: statusWithAuthors.commits[0].avatarKey,
  })
  assert.equal(inlineCommitAv.avatar, `data:image/png;base64,${avatarPngBase64}`)
  assert.equal(statusWithAuthors.commits[1].author, 'Graph Author')
  assert.equal(statusWithAuthors.commits[1].authorInitials, 'GA')
  assert.match(statusWithAuthors.commits[1].avatarKey, /^[0-9a-f]{16}$/)
  const cachedCommitAv = await send({
    action: 'commitAvatar',
    project,
    version: statusAuthorsVer,
    key: statusWithAuthors.commits[1].avatarKey,
  })
  assert.equal(cachedCommitAv.avatar, `data:image/png;base64,${avatarPngBase64}`)

  // Incoming commits with a resolvable authorEmail emit a capability avatarKey without leaking email.
  incomingFixtures = [
    {
      oid: graphOid,
      subject: 'remote avatar fix',
      authorName: 'Remote Dev',
      authorEmail: '54321+remotedev@users.noreply.github.com',
      authoredAt: 1700000006000,
      pushed: true,
    },
  ]
  const incomingAvatarRes = await send({
    action: 'incoming',
    project,
    version: statusAuthorsVer,
    from: 'upstream',
  })
  assert.equal(
    JSON.stringify(incomingAvatarRes).includes('remotedev@users.noreply.github.com'),
    false,
  )
  assert.equal(incomingAvatarRes.commits[0].authorInitials, 'RD')
  assert.equal(typeof incomingAvatarRes.commits[0].authorPalette, 'number')
  assert.match(incomingAvatarRes.commits[0].avatarKey, /^[0-9a-f]{16}$/)
  const incomingAv = await send({
    action: 'commitAvatar',
    project,
    version: statusAuthorsVer,
    key: incomingAvatarRes.commits[0].avatarKey,
  })
  assert.equal(incomingAv.avatar, `data:image/png;base64,${avatarPngBase64}`)
  current = {
    ...remoteStatus,
    head: { branch: 'main', oid, detached: false },
    defaultBranch: 'main',
    upstream: { name: 'origin/main', ahead: 1, behind: 0 },
    changes: { staged: 1, unstaged: 0, untracked: 0, conflicted: 0, insertions: 2, deletions: 0 },
    commits: [
      { oid, subject: 'feat: add guided pr flow', pushed: false, authoredAt: 1700000000000 },
    ],
    push: {
      kind: 'remote',
      remote: 'origin',
      github: { owner: 'octo', repo: 'kettu' },
      branch: 'main',
      setUpstream: false,
    },
  }
  await load()
  featureVer = token

  // Diff encoding projection and real files.setEncoding RPC wiring.
  const prevContent = content
  content = {
    oldText: 'before\n',
    newText: 'after\n',
    encoding: { before: 'gb18030', after: 'utf-8', chosen: null },
  }
  const encodedDiff = await send({
    action: 'diff',
    project,
    version: featureVer,
    path: 'other.txt',
    oid: null,
  })
  assert.deepEqual(encodedDiff.encoding, { before: 'gb18030', after: 'utf-8', chosen: null })
  assert.deepEqual(
    await send({
      action: 'setEncoding',
      project,
      version: featureVer,
      path: 'other.txt',
      oid: null,
      encoding: 'gb18030',
    }),
    { kind: 'done' },
  )
  assert.deepEqual(encodingCalls.at(-1), {
    projectPath: project,
    path: 'other.txt',
    encoding: 'gb18030',
    repository: true,
  })
  assert.deepEqual(
    await send({
      action: 'setEncoding',
      project,
      version: featureVer,
      path: 'other.txt',
      oid: null,
      encoding: null,
    }),
    { kind: 'done' },
  )
  assert.equal(encodingCalls.at(-1).encoding, null)
  await invalid({
    action: 'setEncoding',
    project,
    version: featureVer,
    path: 'other.txt',
    encoding: 'bogus-encoding',
  })
  await invalid({
    action: 'setEncoding',
    project,
    version: featureVer,
    path: 'not-in-changes.txt',
    encoding: 'utf-8',
  })
  content = prevContent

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
          case 'git.branches':
            return {
              branches: [
                { name: 'feat/web', current: true, oid: webOid, committedAt: 1000, worktree: null },
                { name: 'main', current: false, oid: webOid, committedAt: 900, worktree: null },
              ],
              remoteBranches: [],
              remotes: [{ name: 'origin', url: privateField }],
            }
          case 'git.graph':
            return {
              commits: [
                {
                  oid: webOid,
                  shortOid: webOid.slice(0, 7),
                  parents: [],
                  subject: 'subrepo head',
                  authorName: 'Sub Author',
                  authorEmail: privateField,
                  authoredAt: 1700000000000,
                  refs: [{ name: 'feat/web', kind: 'local', current: true }],
                },
              ],
              headOid: webOid,
              currentBranch: 'feat/web',
              detached: false,
              hasMore: false,
              nextSkip: 1,
            }
          case 'git.stashes':
            return []
          case 'git.commitChanges':
            return {
              status: makeStatus(params.projectPath, params.projectPath, 'feat/web', webOid, 12),
              log: privateField,
            }
          case 'git.switchBranch':
            return {
              status: makeStatus(params.projectPath, params.projectPath, params.branch, webOid, 13),
              log: privateField,
            }
          case 'git.discardChanges':
            return {
              status: makeStatus(params.projectPath, params.projectPath, 'feat/web', webOid, 14),
              log: privateField,
            }
          case 'git.push':
            return {
              status: makeStatus(params.projectPath, params.projectPath, 'feat/web', webOid, 15),
              log: privateField,
            }
          case 'projects.rescan':
            return
          case 'projects.deepScan':
            return {
              project: projectMap.get(container),
              scannedDirs: 18,
              maxDirs: 500,
              maxDepth: 5,
              foundCount: 3,
              added: [childApi],
              truncated: false,
              cancelled: false,
            }
          case 'projects.cancelDeepScan':
            return { cancelled: true }
          case 'projects.addRepository':
            return {
              project: projectMap.get(container),
              repositoryPath: params.repositoryPath,
              alreadyPresent: params.repositoryPath === childWeb,
            }
          case 'git.searchReferences':
            return {
              kind: 'ok',
              items: [
                {
                  kind: 'issue',
                  owner: params.owner,
                  repo: params.repo,
                  number: 7,
                  title: 'Subrepo issue',
                  url: `https://github.com/${params.owner}/${params.repo}/issues/7`,
                  state: 'open',
                  updatedAt: 5000,
                },
              ],
            }
          case 'git.unwatch':
            return
          default:
            return assert.fail(`Unexpected host method in multi-repo test: ${method}`)
        }
      },
    },
    project(p) {
      if (projectMap.has(p)) return p
      throw new Error(privateField)
    },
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
  assert.deepEqual(repos.repositories[0].github, { owner: 'octo', repo: 'web' })

  // Multi-repo searchReferences discovers authorized sub-repo GitHub targets (octo/web).
  const subRefRes = await send({ action: 'searchReferences', project: container, query: 'sub' })
  assert.equal(subRefRes.kind, 'ok')
  assert.equal(subRefRes.items.length, 1)
  assert.equal(subRefRes.items[0].url, 'https://github.com/octo/web/issues/7')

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

  // Full sub-repo status, diff, details, branches, graph, stashes, and writes work via handle.
  const subSnap = await send({
    action: 'subrepoStatus',
    project: container,
    version: containerVer,
    handle: webHandle,
  })
  assert.equal(subSnap.kind, 'repo')
  assert.equal(subSnap.handle, webHandle)
  assert.equal(subSnap.branch, 'feat/web')
  assert.equal(subSnap.defaultBranch, 'main')
  assert.deepEqual(subSnap.push, {
    kind: 'remote',
    remote: 'origin',
    branch: 'feat/web',
    setUpstream: false,
    allowed: true,
  })
  assert.equal(calls.at(-2)[0], 'git.status')
  assert.deepEqual(calls.at(-2)[1], { projectPath: childWeb, watcher: 'gpui-git-subrepo' })

  await service.restoreGit({
    view: {
      ...emptySnap,
      id: 1,
      project: container,
      version: containerVer,
      handles: [[webHandle, childWeb]],
      active: { ...subSnap, root: childWeb },
    },
  })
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

  // Reloading subrepoStatus after subrepoDetails enriches its commit list with cached author metadata.
  const subSnapEnriched = await send({
    action: 'subrepoStatus',
    project: container,
    version: containerVer,
    handle: webHandle,
  })
  assert.equal(subSnapEnriched.commits[0].author, subDetail.author)
  assert.equal(subSnapEnriched.commits[0].authorInitials, subDetail.authorInitials)
  assert.equal(subSnapEnriched.commits[0].authorPalette, subDetail.authorPalette)
  assert.equal(subSnapEnriched.commits[0].avatarKey, subDetail.avatarKey)
  assert.equal('authorEmail' in subSnapEnriched.commits[0], false)

  // Sub-repo branches, graph, stashes, commit, discard, switch, and push work on authorized handle.
  const subBranches = await send({
    action: 'branches',
    project: container,
    version: containerVer,
    handle: webHandle,
  })
  assert.equal(subBranches.branches.length, 2)
  const subGraph = await send({
    action: 'graph',
    project: container,
    version: containerVer,
    handle: webHandle,
    limit: 20,
    skip: 0,
  })
  assert.equal(subGraph.commits.length, 1)
  const subStashes = await send({
    action: 'stashes',
    project: container,
    version: containerVer,
    handle: webHandle,
  })
  assert.deepEqual(subStashes, { entries: [], omitted: 0 })
  assert.deepEqual(
    await send({
      action: 'commit',
      project: container,
      version: containerVer,
      handle: webHandle,
      message: 'subrepo commit',
      paths: ['src/app.ts'],
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.commitChanges',
    { projectPath: childWeb, message: 'subrepo commit', paths: ['src/app.ts'] },
  ])
  // Reload sub-repo status before next write (snapshot was consumed on write).
  await send({
    action: 'subrepoStatus',
    project: container,
    version: containerVer,
    handle: webHandle,
  })
  assert.deepEqual(
    await send({
      action: 'discard',
      project: container,
      version: containerVer,
      handle: webHandle,
      confirmed: true,
      paths: ['src/app.ts'],
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.discardChanges',
    { projectPath: childWeb, entries: [{ path: 'src/app.ts', status: 'modified' }] },
  ])
  await send({
    action: 'subrepoStatus',
    project: container,
    version: containerVer,
    handle: webHandle,
  })
  assert.deepEqual(
    await send({
      action: 'push',
      project: container,
      version: containerVer,
      handle: webHandle,
      remote: 'origin',
      branch: 'feat/web',
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.push',
    { projectPath: childWeb, remote: 'origin', branch: 'feat/web' },
  ])

  // Rescan, deep scan, cancel deep scan, and deepScanProgress event work on registered root.
  const rescanned = await send({
    action: 'rescanRepositories',
    project: container,
    version: containerVer,
  })
  assert.equal(rescanned.repositories.length, 3)
  const deepResult = await send({
    action: 'deepScanRepositories',
    project: container,
    version: containerVer,
    scanId: 'scan-1',
  })
  assert.equal(deepResult.scannedDirs, 18)
  assert.equal(deepResult.foundCount, 3)
  assert.equal(deepResult.addedCount, 1)
  assert.equal(deepResult.repositories.repositories.length, 3)
  assert.deepEqual(
    await send({
      action: 'cancelDeepScan',
      project: container,
      version: containerVer,
      scanId: 'scan-1',
    }),
    { cancelled: true },
  )
  const addedNew = await send({
    action: 'addRepository',
    project: container,
    version: containerVer,
    repositoryPath: childApi,
  })
  assert.equal(addedNew.alreadyPresent, false)
  assert.equal(addedNew.repositories.repositories.length, 3)
  const addedExisting = await send({
    action: 'addRepository',
    project: container,
    version: containerVer,
    repositoryPath: childWeb,
  })
  assert.equal(addedExisting.alreadyPresent, true)
  await assert.rejects(
    send({
      action: 'addRepository',
      project: container,
      version: containerVer,
      repositoryPath: '   ',
    }),
    { code: 'invalid_request' },
  )
  events.length = 0
  service.receive({
    type: 'projects.deepScanProgress',
    progress: {
      path: container,
      scanId: 'scan-1',
      scannedDirs: 5,
      maxDirs: 500,
      foundCount: 2,
      currentDepth: 2,
      maxDepth: 5,
      done: false,
    },
  })
  assert.deepEqual(events, [
    [
      1,
      {
        action: 'deepScanProgress',
        project: container,
        version: containerVer,
        scanId: 'scan-1',
        scannedDirs: 5,
        maxDirs: 500,
        foundCount: 2,
        currentDepth: 2,
        maxDepth: 5,
        done: false,
      },
    ],
  ])

  // Writes against non-repo container root without a handle or with a forged handle are rejected.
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
      handle: 'f'.repeat(32),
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
  // Cross-repo file paths cannot be committed through a sub-repo handle (root.ts is not in child).
  await send({
    action: 'subrepoStatus',
    project: mainRepo,
    version: mainVer,
    handle: childHandle,
  })
  await assert.rejects(
    send({
      action: 'commit',
      project: mainRepo,
      version: mainVer,
      handle: childHandle,
      message: 'cross repo write',
      paths: ['root.ts'],
    }),
    { code: 'invalid_request' },
  )
  // Valid sub-repo commit targets mainChild without invalidating root view.
  assert.deepEqual(
    await send({
      action: 'commit',
      project: mainRepo,
      version: mainVer,
      handle: childHandle,
      message: 'worker update',
      paths: ['src/app.ts'],
    }),
    { kind: 'done' },
  )
  assert.deepEqual(calls.at(-1), [
    'git.commitChanges',
    { projectPath: mainChild, message: 'worker update', paths: ['src/app.ts'] },
  ])
  // Root view is STILL valid after the sub-repo commit!
  assert.equal(
    (
      await send({
        action: 'diff',
        project: mainRepo,
        version: mainVer,
        path: 'root.ts',
        oid: null,
      })
    ).kind,
    'text',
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
  // Unregistered worktree root cannot invoke project-level rescan/deepScan.
  await assert.rejects(
    send({ action: 'rescanRepositories', project: worktreeDir, version: wtVer }, 2),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    send({ action: 'deepScanRepositories', project: worktreeDir, version: wtVer }, 2),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    send(
      {
        action: 'addRepository',
        project: worktreeDir,
        version: wtVer,
        repositoryPath: worktreeChild,
      },
      2,
    ),
    { code: 'operation_restricted' },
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

export async function verifyRealGitTempRepo(GitService) {
  const tmpRoot = mkdtempSync(path.join(os.tmpdir(), 'kettu-live-git-test-'))
  const gitEnv = {
    ...process.env,
    GIT_CONFIG_NOSYSTEM: '1',
    GIT_CONFIG_GLOBAL: path.join(tmpRoot, '.gitconfig-empty'),
    GIT_AUTHOR_NAME: 'Kettu Test',
    GIT_AUTHOR_EMAIL: 'test@example.invalid',
    GIT_COMMITTER_NAME: 'Kettu Test',
    GIT_COMMITTER_EMAIL: 'test@example.invalid',
  }
  const git = (cwd, args) =>
    execFileSync('git', args, {
      cwd,
      env: gitEnv,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
    })

  try {
    writeFileSync(gitEnv.GIT_CONFIG_GLOBAL, '')
    const bareRemote = path.join(tmpRoot, 'remote.git')
    const workRepo = path.join(tmpRoot, 'workspace')
    const subRepo = path.join(workRepo, 'packages', 'sub')
    mkdirSync(bareRemote, { recursive: true })
    mkdirSync(workRepo, { recursive: true })
    mkdirSync(subRepo, { recursive: true })

    git(bareRemote, ['init', '--bare', '--initial-branch=main'])
    git(workRepo, ['init', '--initial-branch=main'])
    git(workRepo, ['remote', 'add', 'origin', bareRemote])
    writeFileSync(path.join(workRepo, 'README.md'), 'hello\n')
    writeFileSync(path.join(workRepo, '.gitignore'), 'packages/sub/\n')
    git(workRepo, ['add', 'README.md', '.gitignore'])
    git(workRepo, ['commit', '-m', 'initial commit'])
    git(workRepo, ['push', '-u', 'origin', 'main'])

    git(subRepo, ['init', '--initial-branch=main'])
    writeFileSync(path.join(subRepo, 'index.txt'), 'sub v1\n')
    git(subRepo, ['add', 'index.txt'])
    git(subRepo, ['commit', '-m', 'sub init'])

    const realStatus = (repoDir) => {
      const root = git(repoDir, ['rev-parse', '--show-toplevel']).trim()
      const oid = git(repoDir, ['rev-parse', 'HEAD']).trim()
      const branch = git(repoDir, ['symbolic-ref', '--short', 'HEAD']).trim()
      let upstream
      try {
        const up = git(repoDir, [
          'rev-parse',
          '--abbrev-ref',
          '--symbolic-full-name',
          '@{u}',
        ]).trim()
        const counts = git(repoDir, ['rev-list', '--left-right', '--count', `${up}...HEAD`])
          .trim()
          .split(/\s+/)
        upstream = { name: up, behind: Number(counts[0] || 0), ahead: Number(counts[1] || 0) }
      } catch {
        upstream = null
      }
      const porcelain = git(repoDir, ['status', '--porcelain=v1']).trim()
      let unstaged = 0
      let untracked = 0
      for (const line of porcelain ? porcelain.split('\n') : []) {
        if (line.startsWith('??')) untracked += 1
        else unstaged += 1
      }
      const hasOrigin = git(repoDir, ['remote']).trim().split(/\s+/).includes('origin')
      return {
        projectPath: repoDir,
        repo: { root, gitDir: path.join(root, '.git') },
        head: { branch, oid, detached: false },
        defaultBranch: 'main',
        upstream,
        changes: { staged: 0, unstaged, untracked, conflicted: 0, insertions: 0, deletions: 0 },
        remote: hasOrigin ? { name: 'origin', url: bareRemote } : null,
        push: hasOrigin
          ? { kind: 'remote', remote: 'origin', branch, setUpstream: upstream === null }
          : { kind: 'noRemote' },
        commits: [
          { oid, subject: git(repoDir, ['log', '-1', '--pretty=%s']).trim(), pushed: false },
        ],
        operation: null,
        stale: false,
        updatedAt: Date.now(),
      }
    }

    const realChanges = (repoDir) => {
      const raw = git(repoDir, ['status', '--porcelain=v1'])
      const out = []
      for (const line of raw.split('\n')) {
        if (!line) continue
        const code = line.slice(0, 2)
        const filePath = line.slice(3).trim()
        const status =
          code === '??'
            ? 'untracked'
            : code.includes('D')
              ? 'deleted'
              : code.includes('A')
                ? 'added'
                : 'modified'
        out.push({ path: filePath, oldPath: null, status, insertions: 1, deletions: 0 })
      }
      return out
    }

    const service = new GitService({
      port: {
        async request(method, params) {
          const dir = params?.projectPath
          switch (method) {
            case 'git.status':
              return realStatus(dir)
            case 'git.changes':
              return realChanges(dir)
            case 'git.branches': {
              const lines = git(dir, [
                'for-each-ref',
                '--format=%(refname:short)%09%(objectname)',
                'refs/heads',
              ])
                .trim()
                .split('\n')
                .filter(Boolean)
              const cur = git(dir, ['symbolic-ref', '--short', 'HEAD']).trim()
              return {
                branches: lines.map((l) => {
                  const [name, oid] = l.split('\t')
                  return { name, current: name === cur, oid, committedAt: 1, worktree: null }
                }),
                remoteBranches: [],
                remotes: git(dir, ['remote'])
                  .trim()
                  .split(/\s+/)
                  .filter(Boolean)
                  .map((name) => ({ name, url: bareRemote })),
              }
            }
            case 'git.commitChanges':
              git(dir, ['add', '--', ...params.paths])
              git(dir, ['commit', '-m', params.message, '--', ...params.paths])
              return { status: realStatus(dir), log: '' }
            case 'git.discardChanges':
              for (const entry of params.entries) {
                if (entry.status === 'untracked') {
                  rmSync(path.join(dir, entry.path), { force: true })
                } else {
                  git(dir, ['checkout', '--', entry.path])
                }
              }
              return { status: realStatus(dir), log: '' }
            case 'git.switchBranch':
              git(dir, params.create ? ['switch', '-c', params.branch] : ['switch', params.branch])
              return { status: realStatus(dir), log: '' }
            case 'git.stashes': {
              const out = git(dir, ['stash', 'list', '--format=%gd%x09%H%x09%gs']).trim()
              if (!out) return []
              return out.split('\n').map((line, index) => {
                const [ref, oid, message] = line.split('\t')
                return { index, ref, oid, branch: null, message, createdAt: 1 }
              })
            }
            case 'git.stashPush': {
              const args = ['stash', 'push']
              if (params.includeUntracked) args.push('-u')
              if (params.message) args.push('-m', params.message)
              git(dir, args)
              return { status: realStatus(dir), log: '' }
            }
            case 'git.stashPop':
              git(dir, ['stash', 'pop', params.ref])
              return { status: realStatus(dir), log: '' }
            case 'git.stashDrop':
              git(dir, ['stash', 'drop', params.ref])
              return { status: realStatus(dir), log: '' }
            case 'git.publishBranch':
              git(dir, ['push', '-u', params.remote, 'HEAD'])
              return { status: realStatus(dir), log: '' }
            case 'git.push':
              git(dir, ['push', params.remote, params.branch])
              return { status: realStatus(dir), log: '' }
            case 'git.fetch':
              git(dir, ['fetch'])
              return { status: realStatus(dir), log: '' }
            case 'git.repositories':
              return [
                {
                  root: workRepo,
                  name: 'workspace',
                  source: 'root',
                  branch: 'main',
                  upstream: 'origin/main',
                  ahead: 0,
                  behind: 0,
                  changed: 0,
                  github: null,
                },
                {
                  root: subRepo,
                  name: 'sub',
                  source: 'discovered',
                  branch: 'main',
                  upstream: null,
                  ahead: 0,
                  behind: 0,
                  changed: 1,
                  github: null,
                },
              ]
            case 'git.unwatch':
              return
            default:
              throw new Error(`Unexpected method in real-git test: ${method}`)
          }
        },
      },
      project: (p) => p,
      workspace: (_id, p) => p,
      projectDirectory: {
        get: (p) =>
          p === workRepo
            ? {
                path: workRepo,
                name: 'workspace',
                missing: false,
                archivedAt: null,
                repositories: [
                  { path: workRepo, name: 'workspace', source: 'root', git: true },
                  { path: subRepo, name: 'sub', source: 'discovered', git: true },
                ],
              }
            : undefined,
      },
      emit: () => {},
    })

    let tok = 0
    const send = (data) => service.handle(1, ++tok, data)

    // 1. Create branch, edit + commit, publish branch to isolated bare remote, fetch.
    await send({ action: 'status', project: workRepo })
    assert.deepEqual(
      await send({
        action: 'switch',
        project: workRepo,
        version: tok,
        branch: 'feat/temp-e2e',
        create: true,
      }),
      { kind: 'done' },
    )
    writeFileSync(path.join(workRepo, 'README.md'), 'hello v2\n')
    const s1 = await send({ action: 'status', project: workRepo })
    assert.equal(s1.branch, 'feat/temp-e2e')
    assert.deepEqual(
      await send({
        action: 'commit',
        project: workRepo,
        version: tok,
        message: 'real temp commit',
        paths: ['README.md'],
      }),
      { kind: 'done' },
    )
    await send({ action: 'status', project: workRepo })
    assert.deepEqual(
      await send({
        action: 'publishBranch',
        project: workRepo,
        version: tok,
        confirmed: true,
        remote: 'origin',
      }),
      { kind: 'done' },
    )

    // 2. Real discard restores tracked file content.
    writeFileSync(path.join(workRepo, 'README.md'), 'dirty edit\n')
    await send({ action: 'status', project: workRepo })
    assert.deepEqual(
      await send({
        action: 'discard',
        project: workRepo,
        version: tok,
        confirmed: true,
        paths: ['README.md'],
      }),
      { kind: 'done' },
    )
    assert.equal(readFileSync(path.join(workRepo, 'README.md'), 'utf8'), 'hello v2\n')

    // 3. Real stashPush + stashPop round-trip.
    writeFileSync(path.join(workRepo, 'README.md'), 'stashed work\n')
    await send({ action: 'status', project: workRepo })
    assert.deepEqual(
      await send({
        action: 'stashPush',
        project: workRepo,
        version: tok,
        message: 'wip stash',
        includeUntracked: false,
      }),
      { kind: 'done' },
    )
    assert.equal(readFileSync(path.join(workRepo, 'README.md'), 'utf8'), 'hello v2\n')
    await send({ action: 'status', project: workRepo })
    const stashV = tok
    const stashEntries = await send({ action: 'stashes', project: workRepo, version: stashV })
    assert.equal(stashEntries.entries.length, 1)
    assert.deepEqual(
      await send({
        action: 'stashPop',
        project: workRepo,
        version: stashV,
        ref: stashEntries.entries[0].ref,
        oid: stashEntries.entries[0].oid,
      }),
      { kind: 'done' },
    )
    assert.equal(readFileSync(path.join(workRepo, 'README.md'), 'utf8'), 'stashed work\n')

    // 4. Real dirtyConflict when switching branches with overlapping uncommitted changes.
    await send({ action: 'status', project: workRepo })
    const conflictV = tok
    await send({ action: 'branches', project: workRepo, version: conflictV })
    const conflict = await send({
      action: 'switch',
      project: workRepo,
      version: conflictV,
      branch: 'main',
      create: false,
    })
    assert.equal(conflict.kind, 'dirtyConflict')
    assert.deepEqual(conflict.files, ['README.md'])

    // 5. Real writable nested sub-repo commit through opaque handle.
    writeFileSync(path.join(subRepo, 'index.txt'), 'sub v2\n')
    await send({ action: 'status', project: workRepo })
    const rootV = tok
    const repoList = await send({ action: 'repositories', project: workRepo, version: rootV })
    const subHandle = repoList.repositories.find((r) => !r.isRoot).handle
    await send({ action: 'subrepoStatus', project: workRepo, version: rootV, handle: subHandle })
    assert.deepEqual(
      await send({
        action: 'commit',
        project: workRepo,
        version: rootV,
        handle: subHandle,
        message: 'real subrepo commit',
        paths: ['index.txt'],
      }),
      { kind: 'done' },
    )
    assert.equal(git(subRepo, ['log', '-1', '--pretty=%s']).trim(), 'real subrepo commit')

    await service.close()
  } finally {
    rmSync(tmpRoot, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { testKernelDefines } = await import('../../host-kernel/build.mjs')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-git.ts'), {
    ...runnerOptions,
    define: await testKernelDefines(),
  })
  await verifyLiveGit(module.GitService)
  await verifyMultiRepo(module.GitService)
  await verifyRealGitTempRepo(module.GitService)
  log('Live git checks passed.')
}
