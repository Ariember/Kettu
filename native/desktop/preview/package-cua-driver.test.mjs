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
  const tar =
    process.platform === 'win32'
      ? join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'tar.exe')
      : 'tar'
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
    const result = spawnSync(tar, ['-cf', file('source-archive'), '-C', folder, name], {
      windowsHide: true,
    })
    assert.equal(result.status, 0)
    const release = { archive: hash(await readFile(file('source-archive'))), notices, stamp, name }
    const files = await verifiedDistribution(folder, release)
    assert.deepEqual(
      [...files.keys()].sort(),
      ['version', 'binary.sha256', name, ...notices.map((n) => n.file)].sort(),
    )
    assert.equal(files.get(name).toString(), bytes)
    assert.equal(files.has('source-archive'), false)
    // Verify gzipped tar streams as shipped for Linux and macOS.
    const gz = spawnSync(tar, ['-czf', file('source-archive'), '-C', folder, name], {
      windowsHide: true,
    })
    assert.equal(gz.status, 0)
    const gzRelease = { ...release, archive: hash(await readFile(file('source-archive'))) }
    const gzFiles = await verifiedDistribution(folder, gzRelease)
    assert.equal(gzFiles.get(name).toString(), bytes)
    if (process.platform === 'win32') {
      // Verify .zip archives as shipped for Windows (bsdtar requires a seekable file).
      const zipPath = file('source-archive.zip')
      const zip = spawnSync(tar, ['-acf', zipPath, '-C', folder, name], { windowsHide: true })
      assert.equal(zip.status, 0)
      const zipBytes = await readFile(zipPath)
      await writeFile(file('source-archive'), zipBytes)
      await rm(zipPath, { force: true })
      const zipRelease = { ...release, archive: hash(zipBytes) }
      const zipFiles = await verifiedDistribution(folder, zipRelease)
      assert.equal(zipFiles.get(name).toString(), bytes)
    }
    const restore = spawnSync(tar, ['-cf', file('source-archive'), '-C', folder, name], {
      windowsHide: true,
    })
    assert.equal(restore.status, 0)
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
