import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { channel } from 'node:diagnostics_channel'
import { mkdtemp, readFile, readdir, realpath, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import process from 'node:process'
import { test } from 'node:test'
import { promisify } from 'node:util'
import { buildLiveHelpers } from './live-service-build.mjs'

const run = promisify(execFile)
const binary = (crate) => 'kettu-' + crate + (process.platform === 'win32' ? '.exe' : '')
const cli = (crate) => join(import.meta.dirname, '../..', crate, 'build.mjs')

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
