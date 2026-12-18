// No filesystem or Git operations. All host calls are recorded by this test double.
import assert from 'node:assert/strict'

export async function verifyLiveGit(GitService) {
  const project = '/registered'
  const other = '/another'
  const privateField = 'private-host-field'
  const oid = 'a'.repeat(40)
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
  let worktreeSettings = {
    branchTemplate: 'kettu/{slug}',
    copy: [],
    setup: null,
    waitForSetup: true,
    defaultWorkspace: 'inherit',
  }
  let editDuringLoad = false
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
            return changes
          case 'git.branches':
            return {
              branches: [
                { name: 'main', current: true, oid, committedAt: 1000, worktree: null },
                { name: 'feature', current: false, oid, committedAt: 2000, worktree: null },
                { name: 'busy', current: false, oid, committedAt: 3000, worktree: privateField },
              ],
              remoteBranches: [{ name: 'origin/feature', oid, committedAt: 1500 }],
              remotes: [{ url: privateField }],
            }
          case 'projects.worktreeSettings':
            return { ...worktreeSettings }
          case 'projects.setWorktreeSettings':
            worktreeSettings = { ...params.settings }
            return
          case 'git.commit':
            return {
              oid,
              subject: 'save',
              authorName: 'A',
              authorEmail: privateField,
              files: [file('historical.txt')],
            }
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

  await service.close()
  assert.deepEqual(
    calls.filter(([name]) => name === 'git.unwatch').map(([, p]) => [p.projectPath, p.watcher]),
    [
      [project, 'gpui-git'],
      [other, 'gpui-git'],
      [project, 'gpui-composer'],
    ],
  )
  assert.equal(count('git.commitChanges'), 2)
  assert.equal(count('git.switchBranch'), 3)
}
