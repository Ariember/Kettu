// Run with node native/host-kernel/verify.mjs. Exercise the shipped Node ABI,
// including the JS adapter, without opening a user profile or an agent session.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { execFileSync } from 'node:child_process'
import { mkdtemp, rm } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import process from 'node:process'
import { build } from 'vite'
import { verifyLiveRemoteTerminal } from '../desktop/preview/live-remote-terminal.test.mjs'
import { verifyLiveTerminal } from '../desktop/preview/live-terminal.test.mjs'
import { buildHostKernel } from './build.mjs'
import { verifyRuntime } from './verify-runtime.mjs'

const root = resolve(import.meta.dirname, '../..')
const preview = join(root, 'native/desktop/preview')
const host = join(root, 'src/agent-host')
const shared = join(root, 'src/shared')

async function bundle(outDir) {
  await Promise.all([
    buildHostKernel(outDir),
    build({
      configFile: false,
      root,
      envDir: false,
      logLevel: 'silent',
      resolve: { alias: { '@shared': shared } },
      ssr: { noExternal: true },
      build: {
        ssr: true,
        outDir,
        emptyOutDir: false,
        minify: false,
        rolldownOptions: {
          input: {
            local: join(preview, 'live-terminal.ts'),
            remote: join(preview, 'live-remote-terminal.ts'),
            signIn: join(preview, 'live-agent-signin.ts'),
            protocol: join(preview, 'protocol.ts'),
            port: join(shared, 'port-rpc.ts'),
            reference: join(shared, 'diff-hunks.ts'),
            edits: join(host, 'threads/native-diff.ts'),
            git: join(host, 'git/native-status.ts'),
            kernel: join(host, 'native-kernel.ts'),
            sqlite: join(host, 'native-sqlite.ts'),
            mirror: join(host, 'providers/sqlite-mirror.ts'),
            managed: join(host, 'ssh/native-command.ts'),
            sshConfig: join(root, 'src/host-services/ssh-config.ts'),
            threads: join(host, 'threads/store.ts'),
            'thread-worker': join(host, 'threads/worker.ts'),
            search: join(host, 'search/index.ts'),
            usage: join(host, 'usage/db.ts'),
            files: join(host, 'files.ts'),
            undo: join(host, 'turn-undo.ts'),
            exports: join(root, 'src/host-services/export-write.ts'),
            zipStream: join(root, 'src/remote-host/zip-stream.ts'),
            channel: join(root, 'src/remote-host/node-channel.ts'),
            directory: join(host, 'native-watch.ts'),
            watches: join(host, 'files-watch.ts'),
            settings: join(host, 'prepared.ts'),
            gitWatch: join(host, 'git/watch.ts'),
            ssh: join(root, 'src/remote-host/ssh.ts'),
            stream: join(root, 'src/remote-host/stream-transport.ts'),
          },
          external: [/^node:/],
          output: {
            format: 'cjs',
            entryFileNames: '[name].cjs',
            chunkFileNames: 'chunks/[name]-[hash].cjs',
          },
        },
      },
    }),
  ])
}

async function verify(dir) {
  const require = createRequire(import.meta.url)
  const load = (name) => require(join(dir, name + '.cjs'))
  const { hostKernel, nativeTask } = load('kernel')
  assert.equal(hostKernel(), require(join(dir, 'kettu-host.node')))
  const kernel = hostKernel()
  const document = JSON.stringify({ text: 'worktree 中文 🦊'.repeat(600) })
  const encoded = kernel.encodeEntryJson(document)
  assert.match(encoded, /^KTGZ:/)
  assert.equal(kernel.decodeEntryJson(encoded), document)
  assert.equal(kernel.decodeEntryJson('KTGZ:broken'), null)
  const scanner = new kernel.NativeLineScanner(10, 'hit')
  const bytes = Buffer.from('skip\nhit 🦊\r\n')
  scanner.push(bytes.subarray(0, -3))
  const batch = scanner.push(bytes.subarray(-3))
  assert.deepEqual(batch.texts, ['hit 🦊'])
  assert.deepEqual(batch.ends, [10 + bytes.length])
  assert.deepEqual(
    await nativeTask(
      'history.parseNameStatusWithNumstat',
      {},
      'R100\0old\0new\0',
      '2\t1\t\0old\0new\0',
    ),
    [{ path: 'new', oldPath: 'old', status: 'renamed', insertions: 2, deletions: 1 }],
  )
  if (process.platform === 'win32') {
    const { items } = await nativeTask('network.windowsAdapters', {})
    assert.ok(Array.isArray(items))
    for (const adapter of items) {
      assert.ok(Number.isFinite(adapter.receivedBytes) && adapter.receivedBytes >= 0)
      assert.ok(Number.isFinite(adapter.sentBytes) && adapter.sentBytes >= 0)
    }
  }
  await verifyRuntime(dir, load)
  const { compactHostDiff, prepareIncomingEdits } = load('edits')
  const { applyReverseHunks, hunksOfDiff } = load('reference')
  const oldText = Array.from({ length: 1500 }, (_, i) => 'line number ' + i).join('\n')
  const newText = oldText.replace('number 400', 'updated 🦊').replace('number 995', 'updated 中文')
  const diff = { type: 'diff', path: 'sample', oldText, newText }
  const scope = {}
  const update = { sessionUpdate: 'tool_call', content: [diff] }
  await prepareIncomingEdits({ sessionId: 'test', update }, () => scope)
  const compact = compactHostDiff({ ...diff }, { toolKind: 'edit', scope })
  assert.deepEqual(compact, compactHostDiff({ ...diff }))
  assert.equal(compact.oldLineCount, 1500)
  assert.equal(compact.newLineCount, 1500)
  const hunks = hunksOfDiff(compact)
  assert.equal(hunks.length, 2)
  assert.deepEqual(
    hunks.map((h) => [h.oldStart, h.newStart]),
    [
      [398, 398],
      [993, 993],
    ],
  )
  assert.deepEqual(applyReverseHunks(newText, hunks), { ok: true, text: oldText })
  const ops = [{ kind: 'edit', oldText: '', newText: '', hunks }]
  const disk = { exists: true, text: newText }
  const undo = await nativeTask('undo.reverseFile', { ops, disk })
  assert.deepEqual(undo, { ok: true, action: 'revert', afterExists: true, afterText: oldText })

  // Absent branch data must cross N-API as null, including on an unborn HEAD.
  const initial = {
    status: {
      oid: null,
      branch: 'main',
      detached: false,
      upstream: null,
      ahead: null,
      behind: 0,
      staged: 0,
      unstaged: 0,
      untracked: 1,
      conflicted: 0,
    },
    changedCount: 1,
    recordsBlob: '',
    trackedStatPaths: [],
    trackedTailBlob: '',
    untrackedStatPaths: ['new file'],
    untrackedTailBlob: '',
    folders: [],
    untrackedPaths: [],
  }
  const { parseStatusSnapshot } = load('git')
  assert.deepEqual(
    await parseStatusSnapshot('# branch.oid (initial)\0# branch.head main\0? new file\0', 1),
    initial,
  )
  const rename = '2 R. N... 1 1 1 a b R100 new\0old\0'
  assert.deepEqual(
    await parseStatusSnapshot('# branch.head (detached)\0' + rename + '? dir/\0', 1),
    {
      ...initial,
      status: { ...initial.status, branch: null, detached: true, staged: 1 },
      changedCount: 2,
      recordsBlob: rename,
      trackedStatPaths: ['new'],
      untrackedStatPaths: [],
      folders: ['dir/'],
    },
  )
  const matches = await nativeTask(
    'files.parseGrep',
    { query: 'target', limit: 2, matchChars: 12 },
    'src/a\0' + '2\0target 🦊\n',
  )
  assert.deepEqual(matches, {
    matches: [{ path: 'src/a', line: 2, text: 'target 🦊' }],
    truncated: false,
  })

  await verifyLiveTerminal(load('local').TerminalService, load('signIn').signInMethods)
  await verifyLiveRemoteTerminal(load('remote').RemoteTerminalService, {
    PortRequestError: load('port').PortRequestError,
    PreviewError: load('protocol').PreviewError,
  })
}

// Let Windows unmap the loaded DLL before the parent releases the fixture.
if (process.argv[2] === '--verify-bundle') {
  await verify(process.argv[3])
} else {
  const dir = await mkdtemp(join(tmpdir(), 'kettu-host-kernel-'))
  try {
    await bundle(dir)
    execFileSync(process.execPath, [import.meta.filename, '--verify-bundle', dir], {
      windowsHide: true,
      stdio: 'inherit',
    })
    process.stdout.write('Native host checks passed.\n')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
