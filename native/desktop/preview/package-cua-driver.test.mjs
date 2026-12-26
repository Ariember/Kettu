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
  const name = 'cua-driver.exe'
  const bytes = 'inert packaging fixture'
  const fixture = async (name, value) => writeFile(file(name), value)
  const tar = join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'tar.exe')
  try {
    assert.equal(await copyCuaDriver(runtime, { root }), false)
    assert.equal(await verifyInstalledDriver(folder), false)
    await mkdir(folder, { recursive: true })
    await mkdir(runtime)
    const stamp = '0.0.1 win32-x64\n'
    const notices = ['LICENSE.md', 'THIRD_PARTY_NOTICES.md'].map((file) => ({
      file,
      sha256: hash(file),
    }))
    for (const entry of notices) await fixture(entry.file, entry.file)
    await fixture('version', stamp)
    await fixture(name, bytes)
    await fixture('binary.sha256', hash(bytes) + '\n')
    const zipPath = file('source-archive.zip')
    const zip = spawnSync(tar, ['-acf', zipPath, '-C', folder, name], { windowsHide: true })
    assert.equal(zip.status, 0, zip.stderr?.toString())
    const archive = await readFile(zipPath)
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
