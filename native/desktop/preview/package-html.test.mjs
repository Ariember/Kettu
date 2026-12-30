import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import {
  buildWithHtmlMarkers,
  htmlVersion,
  publishScriptHost,
  scriptHostName,
} from './package-html.mjs'

const project = (req, source = 'registry+https://github.com/rust-lang/crates.io-index') => ({
  packages: [{ name: 'kettu-desktop', dependencies: [{ name: 'gpui-html', req, source }] }],
})
assert.equal(htmlVersion(project('=0.1.0')), '0.1.0')
assert.throws(() => htmlVersion(project('^0.1.0')), /exact gpui-html/)
assert.throws(() => htmlVersion(project('=0.1.0', null)), /registry/)

const root = await mkdtemp(join(tmpdir(), 'gpui html-'))
try {
  const original = 'upstream font'
  const font = 'assets/moz-bullet-font.otf'
  const manifest = join(root, 'Cargo.toml')
  const target = join(root, 'target')
  const metadata = {
    target_directory: target,
    packages: [
      { name: 'blitz-dom', version: '0.2.4', manifest_path: manifest, source: 'registry' },
    ],
  }
  await mkdir(join(root, 'assets'))
  await mkdir(join(root, 'src'))
  await writeFile(manifest, '[package]')
  await writeFile(join(root, 'src/lib.rs'), 'source')
  await writeFile(join(root, 'assets/default.css'), 'style')
  await writeFile(join(root, font), original)
  const build = (extra) => async (config) => {
    assert(config.startsWith('paths='))
    const [stage] = JSON.parse(config.slice('paths='.length))
    assert.equal(await readFile(join(stage, 'src/lib.rs'), 'utf8'), 'source')
    assert.equal(await readFile(join(stage, 'assets/default.css'), 'utf8'), 'style')
    const markers = await readFile(join(stage, font))
    assert.equal(
      createHash('sha256').update(markers).digest('hex'),
      '4138e95bb0f51e6bfebb6ac508f8cda335a42c67ffbdbdbd0abe5dfde6e6ffdc',
    )
    const path = join(root, 'desktop')
    await writeFile(path, Buffer.concat([markers, Buffer.from(extra)]))
    return path
  }
  await buildWithHtmlMarkers(metadata, build('desktop'))
  await assert.rejects(buildWithHtmlMarkers(metadata, build(original)), /list marker font/)
  await assert.rejects(
    buildWithHtmlMarkers(metadata, () => manifest),
    /list marker font/,
  )
  assert.equal(await readFile(join(root, font), 'utf8'), original)
  assert.deepEqual(await readdir(target), [])
  await publishScriptHost(manifest, target)
  await assert.rejects(publishScriptHost(join(root, 'absent'), target), { code: 'ENOENT' })
  assert.equal(await readFile(join(target, scriptHostName), 'utf8'), '[package]')
  await publishScriptHost(join(root, 'src/lib.rs'), target)
  assert.equal(await readFile(join(target, scriptHostName), 'utf8'), 'source')
  assert.deepEqual(await readdir(target), [scriptHostName])
} finally {
  await rm(root, { recursive: true, force: true })
}
