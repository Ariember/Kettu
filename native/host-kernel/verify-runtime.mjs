import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdir, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import process from 'node:process'
import { PassThrough } from 'node:stream'
import { clearTimeout, setTimeout } from 'node:timers'
import { Worker } from 'node:worker_threads'
import { deflateRawSync, inflateRawSync } from 'node:zlib'

// A private process tree gives the native snapshot, busy probe and teardown
// the same pair of live PIDs. Both children expire on their own if interrupted.
async function verifyProcessTree(kernel) {
  const parent = spawn(
    process.execPath,
    [
      '-e',
      `
    const child = require('node:child_process').spawn(
      process.execPath, ['-e', 'setTimeout(() => {}, 15000)'], { windowsHide: true }
    )
    child.on('spawn', () => process.send(child.pid))
    child.on('exit', () => { if (process.connected) process.disconnect() })
    process.on('disconnect', () => child.kill())
  `,
    ],
    { windowsHide: true, stdio: ['ignore', 'ignore', 'inherit', 'ipc'] },
  )
  try {
    const [leaf] = await once(parent, 'message')
    const pid = parent.pid
    const rows = await kernel.listProcessTreeRows(false)
    assert.equal(rows.find((row) => row.pid === leaf)?.ppid, pid)
    if (process.platform === 'win32') {
      assert.deepEqual(await kernel.findBusyWindowsShells([pid]), [pid])
      const { creationTicks } = rows.find((row) => row.pid === pid)
      assert.ok(creationTicks)
      const stale = await kernel.killWindowsProcessTree([pid], 5000, [{ pid, creationTicks: '1' }])
      assert.equal(stale.terminated, 0)
      const result = await kernel.killWindowsProcessTree([pid], 5000, [{ pid, creationTicks }])
      // Windows can also attach conhost.exe to either child.
      assert.equal(result.timedOut, false)
      assert.deepEqual(result.failedPids, [])
      assert.ok(result.terminated >= 2)
      const live = await kernel.listProcessTreeRows(false)
      for (const original of rows.filter((row) => row.pid === pid || row.pid === leaf)) {
        assert.ok(
          !live.some(
            (row) => row.pid === original.pid && row.creationTicks === original.creationTicks,
          ),
        )
      }
    } else {
      const input = [{ shellPid: pid, busy: false }]
      const [busy] = await kernel.collectUnixBusyTerminals(input)
      assert.ok(busy.backgroundRoots.some((row) => row.pid === leaf))
      const [excluded] = await kernel.collectUnixBusyTerminals(input, [leaf])
      assert.deepEqual(excluded.backgroundRoots, [])
    }
  } finally {
    if (parent.connected) parent.disconnect()
  }
}

// The packaged adapters resolve the addon from a shared chunk. Check that a
// remote file retains its version across compression and a conflicting save.
async function verifyFileTransfer(dir, load) {
  const { FilesService } = load('files')
  const { nodeCompression } = load('channel')
  const files = new FilesService({ platform: process.platform })
  const root = join(dir, 'transfer')
  await mkdir(root)
  const name = 'note.txt'
  const bytes = Buffer.from('worktree 中文 🦊\n'.repeat(4000))
  const raw = await nodeCompression.inflate(deflateRawSync(bytes), bytes.length)
  assert.ok(raw)
  await files.save(root, name, raw, false)
  const original = await files.read(root, name, true)
  assert.equal(original.kind, 'text')
  assert.equal(original.version, await load('kernel').hostKernel().sha256(bytes))
  const compressed = await nodeCompression.deflate(Buffer.from(original.text))
  assert.deepEqual(inflateRawSync(compressed), bytes)
  assert.equal(await nodeCompression.inflate(compressed, bytes.length - 1), null)
  const saved = await files.write(root, name, 'updated', original.version)
  await assert.rejects(files.write(root, name, 'stale', original.version), { code: 'conflict' })
  const current = await files.read(root, name, true)
  assert.equal(current.version, saved.version)
  assert.equal(current.text, 'updated')

  // Restore the original bytes, then stream the same file through the two
  // native adapters used for remote archives and local exports.
  const target = join(root, name)
  const undo = load('undo')
  const change = {
    kind: 'tool',
    id: 'edit',
    title: 'Edit',
    toolKind: 'edit',
    status: 'completed',
    content: [{ type: 'diff', path: target, oldText: original.text, newText: current.text }],
  }
  const input = { workRoot: root, platform: process.platform, entries: [change] }
  const preview = await undo.previewTurnUndo(input)
  assert.equal(preview.canApply, true)
  const result = await undo.applyTurnUndo({ ...input, expectedDigests: preview.fileDigests })
  assert.equal(result.status, 'applied')
  assert.deepEqual(result.revertedFiles, [name])

  const { collectZipEntries, streamZipEntries } = load('zipStream')
  const signal = new globalThis.AbortController().signal
  const entries = await collectZipEntries([{ fsPath: target, archiveName: name }], signal)
  const archive = join(root, 'export.zip')
  await load('exports').streamExportFileAtomic(archive, async (write) => {
    for await (const chunk of streamZipEntries(entries, signal)) await write(chunk)
  })
  const reader = await load('kernel').hostKernel().openZipFile(archive)
  try {
    assert.deepEqual(
      reader.entries(0).map((entry) => entry.path),
      [name],
    )
    await reader.openEntry(0, bytes.length)
    const chunks = []
    for (;;) {
      const chunk = await reader.readChunk(8192)
      if (chunk === null) break
      chunks.push(chunk)
    }
    assert.deepEqual(Buffer.concat(chunks), bytes)
  } finally {
    await reader.close()
  }
}

// Exercise the same worker boundary as the desktop, including large transferable
// blobs and the reader's separate connection to the writer's WAL.
async function verifyStorage(dir, load) {
  const kernel = load('kernel').hostKernel()
  const lockFile = join(dir, 'gpui-lock.sqlite')
  const lock = await kernel.lockProfile(lockFile)
  assert.ok(lock)
  assert.equal(await kernel.lockProfile(lockFile), null)
  await lock.close()
  const next = await kernel.lockProfile(lockFile)
  assert.ok(next)
  await next.close()

  const { openSqlite } = load('sqlite')
  const snapshot = join(dir, 'snapshot.db')
  const source = openSqlite(':memory:', { timeout: 123, readBigInts: true })
  try {
    assert.equal(source.prepare('PRAGMA busy_timeout').get().timeout, 123n)
    assert.equal(source.prepare('PRAGMA foreign_keys').get().foreign_keys, 1n)
    const unusual = source
      .prepare('SELECT ? AS "__proto__", ? AS real, ? AS big')
      .get('text', 42, 42n)
    assert.equal(Object.getPrototypeOf(unusual), null)
    assert.deepEqual(Object.entries(unusual), [
      ['__proto__', 'text'],
      ['real', 42],
      ['big', 42n],
    ])
    source.exec('CREATE TABLE t(i INTEGER PRIMARY KEY, data BLOB) STRICT')
    const insert = source.prepare('INSERT INTO t(i, data) VALUES(?, ?)')
    insert.run(1n, new Uint8Array([0, 255]))
    insert.run(2n, new Uint8Array())
    insert.run(9_007_199_254_740_993n, null)
    const rows = source.prepare('SELECT * FROM t ORDER BY i')
    const a = rows.iterate()
    const b = rows.iterate()
    assert.equal(a.next().value.i, 1n)
    assert.deepEqual(b.next().value.data, new Uint8Array([0, 255]))
    assert.equal(a.next().value.i, 2n)
    b.return()
    assert.equal(a.next().value.i, 9_007_199_254_740_993n)
    a.return()
    source.prepare('VACUUM INTO ?').run(snapshot)
  } finally {
    source.close()
  }
  const ro = openSqlite(snapshot, { readOnly: true })
  try {
    const select = ro.prepare('SELECT max(i) AS n FROM t')
    assert.throws(() => select.get(), /safe integer/)
    select.setReadBigInts(true)
    assert.equal(select.get().n, 9_007_199_254_740_993n)
    assert.throws(
      () => ro.exec('DELETE FROM t'),
      (error) => (error.errcode & 255) === 8,
    )
  } finally {
    ro.close()
  }

  const { snapshotSqliteDatabase, syncSqliteMirrorBack } = load('mirror')
  const target = join(dir, 'mirror.db')
  const baseline = join(dir, 'baseline.db')
  assert.equal(await snapshotSqliteDatabase(snapshot, target, baseline), true)
  const copy = openSqlite(target, { readBigInts: true })
  try {
    copy
      .prepare('UPDATE t SET data = ? WHERE i = ?')
      .run(new Uint8Array([7, 0, 9]), 9007199254740993n)
  } finally {
    copy.close()
  }
  await syncSqliteMirrorBack({ source: snapshot, target, baseline })
  // Verify interoperability with the older backend independently of the native binding.
  const { DatabaseSync } = await import('node:sqlite')
  const check = new DatabaseSync(snapshot, { readOnly: true })
  try {
    assert.deepEqual(
      check.prepare('SELECT data FROM t WHERE i = ?').get(9007199254740993n).data,
      new Uint8Array([7, 0, 9]),
    )
  } finally {
    check.close()
  }

  const { ThreadStore, nodeThreadWorker } = load('threads')
  const errors = []
  const log = (level, message) => {
    if (level === 'error') errors.push(message)
  }
  const file = join(dir, 'threads.db')
  const store = new ThreadStore({
    file,
    log,
    createWorker: (workerData) =>
      nodeThreadWorker(new Worker(join(dir, 'thread-worker.cjs'), { workerData })),
  })
  const head = { agentId: 'codex', acpSessionId: 'fixture' }
  const entry = { kind: 'user', id: 'u', content: [{ type: 'text', text: 'CAFÉ 中文' }] }
  const data = new Uint8Array(32 * 1024).fill(0xff)
  data[3] = 0
  try {
    assert.equal(await store.ready, 'created', errors.join('\n'))
    await store.write('s', {
      head,
      entries: [{ pos: 0, entry }],
      blobs: [{ hash: 'b', mime: 'image/png', data }],
    })
    await assert.rejects(
      store.write('s', { head, entries: [{ pos: 0, entry: { ...entry, id: 'collision' } }] }),
      { code: 'conflict' },
    )
    assert.deepEqual((await store.load('s')).entries, [{ pos: 0, entry }])
    assert.deepEqual((await store.blob('s', 'b')).data, data)
    await store.rebuildSearchIndex()
    const { matches, capped } = await store.find('s', ['cafe', '中文'], 1)
    assert.deepEqual(matches, [{ pos: 0, entryId: 'u', role: 'user', occurrences: 2 }])
    assert.equal(capped, false)
    const { candidates } = await store.search(['cafe', '中文'])
    assert.deepEqual(
      candidates.map((c) => [c.sessionId, c.pos, c.matches]),
      [['s', 0, 1]],
    )
  } finally {
    await store.close()
  }
  const index = new DatabaseSync(join(dir, load('search').INDEX_FILE), { readOnly: true })
  try {
    assert.equal(index.prepare("SELECT value FROM meta WHERE key = 'fts'").get().value, '1')
  } finally {
    index.close()
  }
  const db = load('usage').UsageDb.open(join(dir, 'usage.db'), log)
  const cursor = {
    id: 'cursor',
    agentId: 'codex',
    size: 42,
    mtimeNs: 1_812_345_678_901_234_567n,
    offset: 0,
    tail: null,
    state: null,
  }
  try {
    db.write([], cursor)
    assert.deepEqual(db.cursor(cursor.id), cursor)
  } finally {
    db.close()
  }
  assert.deepEqual(errors, [])
}

// The injected program echoes the tunnel's raw bytes without opening a network connection.
async function verifyTransports(dir, load) {
  const { streamTransport } = load('stream')
  const socket = new PassThrough()
  const transport = streamTransport(socket)
  const received = []
  transport.onMessage((message) => {
    received.push([...message])
    if (received.length === 1) transport.pause()
  })
  socket.write(Buffer.from([0]))
  socket.write(Buffer.from([2, 0, 255, 0, 1, 3]))
  assert.deepEqual(received, [[0, 255]])
  transport.resume()
  assert.deepEqual(received, [[0, 255], [3]])
  assert.throws(() => transport.send(new Uint8Array(65536)), RangeError)
  transport.close()

  const { SshForward, SSH_LOOPBACK } = load('ssh')
  const target = { host: SSH_LOOPBACK, port: 3333 }
  const echo = join(dir, 'echo.cjs')
  await writeFile(echo, 'process.stdin.pipe(process.stdout)')
  const program = { command: process.execPath, args: [echo] }
  const forward = new SshForward(program, { target: 'fixture', port: target.port })
  const tunnel = await forward.connect(target, new globalThis.AbortController().signal)
  const closed = new Promise((resolve) => tunnel.onClose(resolve))
  const message = new Promise((resolve) => tunnel.onMessage(resolve))
  const payload = Uint8Array.from({ length: 65535 }, (_, i) => i)
  try {
    tunnel.send(payload)
    await tunnel.drained()
    assert.deepEqual(new Uint8Array(await Promise.race([message, closed])), payload)
  } finally {
    tunnel.close()
    await closed
  }
  assert.equal(forward.problem(), null)
  const command = await load('ssh').runSsh(program, { target: 'fixture' }, 'hello 中文', {
    timeoutMs: 5000,
    signal: new globalThis.AbortController().signal,
  })
  assert.deepEqual(command, { code: 0, stdout: 'hello 中文', stderr: '', problem: null })

  // Exercise OpenSSH's configuration printer, never a network connection.
  // Select the explicit -F branch even on Windows so only our fixture is read.
  const { createSystemResolve, customSshConfigArgs } = load('sshConfig')
  const home = join(dir, 'ssh-home')
  await mkdir(join(home, '.ssh'), { recursive: true })
  const [flag, config] = customSshConfigArgs(home, 'linux')
  assert.equal(flag, '-F')
  await writeFile(config, 'Host kettu-fixture\n  HostName 127.0.0.1\n  User fixture\n  Port 2208\n')
  const answer = await createSystemResolve(home, 'linux')('kettu-fixture')
  if (answer === 'missing') {
    process.stderr.write('OpenSSH is unavailable. Skipping the ssh -G fixture.\n')
  } else {
    assert.equal(typeof answer, 'object')
    assert.ok(/^port 2208\r?$/m.test(answer.stdout))
    assert.ok(/^user fixture\r?$/m.test(answer.stdout))
  }

  const { runNativeBufferedCommand } = load('managed')
  const options = {
    command: process.execPath,
    args: ['-e', 'process.stdout.write(Buffer.from([0,255,4]));process.stderr.write("note")'],
    timeoutMs: 5000,
    maxStdoutBytes: 2,
    maxStderrBytes: 32,
    masterFdGraceMs: 250,
  }
  const result = await runNativeBufferedCommand(options)
  assert.equal(result.code, 0)
  assert.equal(result.truncated, true)
  assert.deepEqual(result.stdout, Buffer.from([0, 255]))
  assert.equal(result.stderr, 'note')
  const wait = { ...options, args: ['-e', 'setInterval(() => {}, 1000)'] }
  const abort = new globalThis.AbortController()
  const pending = runNativeBufferedCommand({ ...wait, signal: abort.signal })
  abort.abort()
  assert.equal((await pending).aborted, true)
  const timeout = await runNativeBufferedCommand({ ...wait, timeoutMs: 100 })
  assert.equal(timeout.timedOut, true)
  assert.equal(timeout.code, null)
}

async function verifyWatch(dir, load) {
  const folder = join(dir, 'workspace')
  await mkdir(folder)
  let change = Promise.withResolvers()
  const files = new (load('watches').FilesWatches)({
    platform: process.platform,
    debounceMs: 10,
    intervalMs: 0,
    changed: (port, name) => change.resolve([port, name]),
    log: (_level, message) => change.reject(new Error(message)),
  })
  try {
    files.add(folder, 'tab', 'project')
    // Wait for the reconciliation after async watch startup.
    assert.deepEqual(await change.promise, ['tab', 'project'])
    change = Promise.withResolvers()
    await writeFile(join(folder, '本地.txt'), 'data')
    assert.deepEqual(await change.promise, ['tab', 'project'])
  } finally {
    files.stop()
  }
  const { watchDirectory } = load('directory')
  const ready = Promise.withResolvers()
  const changed = Promise.withResolvers()
  let stale = 0
  const first = watchDirectory(folder, () => stale++, ready.reject, { onReady: ready.resolve })
  const second = watchDirectory(folder, changed.resolve, changed.reject)
  try {
    await ready.promise
    first.close()
    await writeFile(join(folder, 'replacement.txt'), 'new')
    assert.equal(await changed.promise, 'replacement.txt')
    assert.equal(stale, 0)
  } finally {
    first.close()
    second.close()
  }

  // Before an agent has saved its first settings file there may be no
  // configuration directory at all. Verify initial creation and later edits.
  const configDir = join(folder, 'provider', 'config')
  let settings = Promise.withResolvers()
  const unwatch = load('settings').watchSettings(
    [{ dir: configDir, names: ['settings.json'] }],
    () => settings.resolve(),
    10,
    (message) => settings.reject(new Error(message)),
  )
  try {
    await mkdir(configDir, { recursive: true })
    const file = join(configDir, 'settings.json')
    await writeFile(file, '{"enabled":true}')
    await settings.promise
    settings = Promise.withResolvers()
    await writeFile(file, '{"enabled":false}')
    await settings.promise
  } finally {
    unwatch()
  }

  const gitDir = join(dir, '.git')
  await mkdir(gitDir)
  const event = Promise.withResolvers()
  const watch = await load('gitWatch').watchGitDir({
    gitDir,
    commonDir: gitDir,
    debounceMs: 10,
    onChange: event.resolve,
    onError: event.reject,
  })
  try {
    await writeFile(join(gitDir, 'index'), 'index')
    assert.deepEqual(await event.promise, { refs: false, worktree: true })
  } finally {
    watch.close()
  }
}

export async function verifyRuntime(dir, load) {
  const deadline = setTimeout(() => {
    throw new Error('Native runtime check timed out')
  }, 30000)
  try {
    await verifyProcessTree(load('kernel').hostKernel())
    await verifyFileTransfer(dir, load)
    await verifyStorage(dir, load)
    await verifyTransports(dir, load)
    await verifyWatch(dir, load)
  } finally {
    clearTimeout(deadline)
  }
}
