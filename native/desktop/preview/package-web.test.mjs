import assert from 'node:assert/strict'
import console from 'node:console'
import { link, mkdir, mkdtemp, readFile, readdir, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import process from 'node:process'
import { copyWebBundle } from './package-web.mjs'

const dir = await mkdtemp(join(tmpdir(), 'kettu-desktop-web-'))
const source = join(dir, 'dist')
const target = join(dir, 'runtime', 'web')
const put = (file, content) => writeFile(join(source, file), content)
try {
  await mkdir(join(source, 'assets'), { recursive: true })
  await mkdir(join(source, 'icons'))
  await put('manifest.webmanifest', '{}')
  await put('third-party-notices.txt', 'Bundled component notices')
  await put('hidden.txt', 'host data')
  await put('index.html', '<script type="module" src="https://foreign.invalid/index.js"></script>')
  await assert.rejects(copyWebBundle(source, target), /local entry script/)
  await put('index.html', '<script type="module" src="/assets/entry.js"></script>')
  await assert.rejects(copyWebBundle(source, target), { code: 'ENOENT' })
  await put('assets/entry.js', '// browser entry')
  await put('assets/entry.js.map', '// source map')
  await put('icons/app.svg', '<svg/>')
  await link(join(source, 'hidden.txt'), join(source, 'assets', 'linked.txt'))
  await assert.rejects(copyWebBundle(source, target), /without file links/)
  await rm(join(source, 'assets', 'linked.txt'))
  const linkPath = join(source, 'assets', 'extra')
  await symlink(join(source, 'icons'), linkPath, process.platform === 'win32' ? 'junction' : 'dir')
  await assert.rejects(copyWebBundle(source, target), /public web build/)
  await rm(linkPath)
  await copyWebBundle(source, target)
  assert.deepEqual((await readdir(target)).sort(), [
    'assets',
    'icons',
    'index.html',
    'manifest.webmanifest',
    'third-party-notices.txt',
  ])
  assert.deepEqual(await readdir(join(target, 'assets')), ['entry.js'])
  assert.equal(await readFile(join(target, 'icons', 'app.svg'), 'utf8'), '<svg/>')
  assert.equal(
    await readFile(join(target, 'third-party-notices.txt'), 'utf8'),
    'Bundled component notices',
  )
  await put('assets/entry.js', '// updated entry')
  await assert.rejects(copyWebBundle(source, target))
  assert.equal(await readFile(join(target, 'assets', 'entry.js'), 'utf8'), '// browser entry')
  assert.deepEqual(await readdir(join(dir, 'runtime')), ['web'])
} finally {
  await rm(dir, { recursive: true, force: true })
}
console.log('Native LAN web client packaging checks passed.')
