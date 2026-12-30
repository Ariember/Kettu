import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { channel } from 'node:diagnostics_channel'
import {
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  realpath,
  rm,
  symlink,
  writeFile,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import process from 'node:process'
import { test } from 'node:test'
import { promisify } from 'node:util'
import { buildLiveHelpers, liveBundleFingerprint } from './live-service-build.mjs'

const run = promisify(execFile)
const binary = (crate) => 'kettu-' + crate + (process.platform === 'win32' ? '.exe' : '')
const cli = (crate) => join(import.meta.dirname, '../..', crate, 'build.mjs')

test('live bundle reuse tracks build inputs, target and the selected web root', async (t) => {
  const parent = await realpath(tmpdir())
  const root = await mkdtemp(join(parent, 'kettu live inputs-'))
  t.after(async () => {
    assert.equal(dirname(await realpath(root)), parent)
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  })
  async function put(name, text = 'initial') {
    const file = join(root, name)
    await mkdir(dirname(file), { recursive: true })
    await writeFile(file, text)
  }
  const inputs = [
    'src/agent-host/subdir/service.ts',
    'native/host-kernel/core/Cargo.toml',
    'native/host-kernel/core/src/lib.rs',
    'native/desktop/assets/tokens.css',
    'native/bridge/version.json',
    'tools/daemon/install.sh',
    'tools/daemon/uninstall.sh',
    'packages/plugin-api/checks.mjs',
    'packages/plugin-api/template/test/plugin.test.mjs',
  ]
  const ignored = [
    'node_modules/.cache/tool/result',
    'src/shared/node_modules/.bin/tool',
    'packages/plugin-api/sample/index.js',
    'unrelated/nested/source.ts',
  ]
  for (const file of [
    ...inputs,
    ...ignored,
    'package.json',
    'pnpm-lock.yaml',
    'tsconfig.json',
    'native/desktop/preview/live-host.ts',
    'native/host-kernel/build.rs',
    'native/host-kernel/rust-toolchain.toml',
    'native/host-kernel/LICENSE-Pinara',
    'tools/build/native-helper.mjs',
    'patches/test.patch',
  ]) {
    await put(file)
  }
  for (const crate of ['browser-host', 'mcp-bridge', 'host-kernel']) {
    for (const file of ['Cargo.toml', 'Cargo.lock', 'build.mjs', 'src/main.rs']) {
      await put(join('native', crate, file))
    }
  }
  await symlink(join(root, 'unrelated'), join(root, 'src/linked'), 'junction')
  const key = (target = 'x86_64-pc-windows-msvc') => liveBundleFingerprint(root, target)
  let previous = await key()
  assert.notEqual(await key('aarch64-pc-windows-msvc'), previous)
  for (const file of ignored) await put(file, 'not bundled')
  assert.equal(await key(), previous)
  await put('out/web/index.html')
  const web = await key()
  assert.notEqual(web, previous)
  await put('out/web/extra.js')
  assert.equal(await key(), web)

  previous = web
  for (const file of inputs) {
    await put(file, 'changed contents')
    const current = await key()
    assert.notEqual(current, previous, file)
    previous = current
  }
  await put('src/new-worker.ts')
  assert.notEqual(await key(), previous)
  await rm(join(root, 'src/new-worker.ts'))
  assert.equal(await key(), previous)
  await rm(join(root, 'native/bridge/version.json'))
  await assert.rejects(key(), { code: 'ENOENT' })
})

test('live builds invoke Cargo directly and keep the service check free of the browser host', async () => {
  const parent = await realpath(tmpdir())
  const dir = await mkdtemp(join(parent, 'kettu live helpers-'))
  const full = join(dir, 'full')
  const check = join(dir, 'service check')
  const packaged = join(dir, 'CLI output')
  try {
    const children = []
    const events = channel('child_process')
    const record = (event) => children.push(event.process)
    events.subscribe(record)
    try {
      await buildLiveHelpers(check, true)
      assert.deepEqual(
        children.map((child) => child.spawnfile),
        ['cargo'],
      )
      children.length = 0
      await buildLiveHelpers(full)
      assert.deepEqual(
        children.map((child) => child.spawnfile),
        ['cargo', 'cargo'],
      )
    } finally {
      events.unsubscribe(record)
    }
    assert.deepEqual((await readdir(check)).sort(), [binary('mcp-bridge'), 'node.path'])
    assert.deepEqual((await readdir(full)).sort(), [
      binary('browser-host'),
      binary('mcp-bridge'),
      'node.path',
    ])
    for (const bundle of [check, full]) {
      assert.equal(await readFile(join(bundle, 'node.path'), 'utf8'), process.execPath)
    }
    for (const crate of ['mcp-bridge', 'browser-host']) {
      const file = binary(crate)
      const { stdout } = await run(process.execPath, [cli(crate), packaged], { windowsHide: true })
      assert.equal(stdout.trim(), file + ' -> ' + join(packaged, file))
      const actual = await readFile(join(full, file))
      assert.ok(actual.length)
      assert.deepEqual(await readFile(join(packaged, file)), actual)
    }
    const blocked = join(dir, 'not a directory')
    await writeFile(blocked, 'untouched')
    await assert.rejects(
      buildLiveHelpers(blocked),
      (error) => error instanceof AggregateError && error.errors.length === 2,
    )
    assert.equal(await readFile(blocked, 'utf8'), 'untouched')
  } finally {
    assert.equal(dirname(await realpath(dir)), parent)
    await rm(dir, { recursive: true, force: true, maxRetries: 3 })
  }
})

test('helper CLIs distinguish invalid usage from a missing Cargo installation', async () => {
  await assert.rejects(run(process.execPath, [cli('mcp-bridge')], { windowsHide: true }), {
    code: 2,
    stderr: /usage: node native\/mcp-bridge\/build\.mjs/,
  })
  const env = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => name.toLowerCase() !== 'path'),
  )
  await assert.rejects(
    run(process.execPath, [cli('browser-host'), import.meta.filename], {
      windowsHide: true,
      env: { ...env, PATH: import.meta.dirname },
    }),
    { code: 1, stderr: /cargo was not found on PATH/ },
  )
})
