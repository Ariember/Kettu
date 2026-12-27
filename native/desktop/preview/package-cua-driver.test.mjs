import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { spawnSync } from 'node:child_process'
import { link, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import {
  copyCuaDriver,
  verifiedDistribution,
  verifyInstalledDriver,
} from './package-cua-driver.mjs'

export async function verifyCuaPackaging() {
  const root = await mkdtemp(join(tmpdir(), 'gpui-offline-driver-'))
  const folder = join(root, 'resources', 'cua-driver')
  const runtime = join(root, 'runtime')
  const file = (name) => join(folder, name)
  const hash = (value) => createHash('sha256').update(value).digest('hex')
  const windows = process.platform === 'win32'
  const name = windows ? 'cua-driver.exe' : 'cua-driver'
  const bytes = 'inert packaging fixture'
  const fixture = async (name, value) => writeFile(file(name), value)
  const tar = windows
    ? join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'tar.exe')
    : '/usr/bin/tar'
  try {
    assert.equal(await copyCuaDriver(runtime, { root }), false)
    assert.equal(await verifyInstalledDriver(folder), false)
    await mkdir(folder, { recursive: true })
    await mkdir(runtime)
    const stamp = windows ? '0.0.1 win32-x64\n' : '0.0.1 linux-x64\n'
    const notices = ['LICENSE.md', 'THIRD_PARTY_NOTICES.md'].map((file) => ({
      file,
      sha256: hash(file),
    }))
    for (const entry of notices) await fixture(entry.file, entry.file)
    await fixture('version', stamp)
    await fixture(name, bytes)
    await fixture('binary.sha256', hash(bytes) + '\n')
    const path = file(windows ? 'source-archive.zip' : 'source-archive.tar.gz')
    const packed = spawnSync(tar, [windows ? '-acf' : '-czf', path, '-C', folder, name], {
      windowsHide: true,
    })
    if (packed.error) throw packed.error
    assert.equal(packed.status, 0, packed.stderr.toString())
    const archive = await readFile(path)
    await fixture('source-archive', archive)
    const release = { archive: hash(archive), notices, stamp, name }
    const files = await verifiedDistribution(folder, release)
    assert.deepEqual(
      [...files.keys()].sort(),
      ['version', 'binary.sha256', name, ...notices.map((n) => n.file)].sort(),
    )
    assert.equal(files.get(name).toString(), bytes)
    assert.equal(files.has('source-archive'), false)
    await assert.rejects(() => copyCuaDriver(runtime, { root }), /version/)
    await assert.rejects(
      () => verifiedDistribution(folder, { ...release, archive: hash('tampered') }),
      /archive/,
    )
    await fixture('LICENSE.md', 'changed')
    await assert.rejects(() => verifiedDistribution(folder, release), /license/)
    await fixture('LICENSE.md', 'LICENSE.md')
    await fixture(name, 'changed')
    await assert.rejects(() => verifiedDistribution(folder, release), /changed/)
    await fixture('binary.sha256', hash('changed') + '\n')
    await assert.rejects(() => verifiedDistribution(folder, release), /differs/)

    // A locally thinned macOS installation must ship the original universal binary.
    const mac = { ...release, stamp: '0.0.1 darwin-arm64\n' }
    await fixture('version', mac.stamp)
    const original = await verifiedDistribution(folder, mac)
    assert.equal(original.get(name).toString(), bytes)
    assert.equal(original.get('binary.sha256').toString(), hash(bytes) + '\n')
    await fixture('version', stamp)
    await link(file(name), file('hardlink'))
    await assert.rejects(() => verifiedDistribution(folder, release), /Invalid/)
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  await verifyCuaPackaging()
  console.log('Offline Cua packaging checks passed.')
}
