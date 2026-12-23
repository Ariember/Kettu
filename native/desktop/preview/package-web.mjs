// The native desktop can include the upstream browser client without an
// Electron runtime. Import a built out/web directory with its own notices.
import { copyFile, lstat, mkdir, mkdtemp, readdir, readFile, rename, rm } from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import process from 'node:process'
import console from 'node:console'

const main = fileURLToPath(import.meta.url)
const build = resolve(dirname(main), '../../../out')

async function regular(path, directory = false) {
  const info = await lstat(path)
  if (directory ? !info.isDirectory() : !info.isFile() || info.nlink !== 1)
    throw new Error('Expected a web build without file links')
}

async function copyTree(dir, out) {
  await mkdir(out)
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const src = join(dir, entry.name)
    const dest = join(out, entry.name)
    if (entry.isSymbolicLink() || entry.name.startsWith('.'))
      throw new Error('Only public web build assets can be packaged')
    if (entry.isDirectory()) await copyTree(src, dest)
    else {
      await regular(src)
      if (!entry.name.endsWith('.map')) await copyFile(src, dest)
    }
  }
}

export async function copyWebBundle(source, destination) {
  await regular(source, true)
  const directories = ['assets', 'icons']
  const files = ['index.html', 'manifest.webmanifest', 'third-party-notices.txt']
  for (const dir of directories) await regular(join(source, dir), true)
  for (const file of files) await regular(join(source, file))
  const index = await readFile(join(source, 'index.html'), 'utf8')
  const entry = index.match(
    /<script\s[^>]*type="module"[^>]*src="\/assets\/([a-zA-Z0-9_.-]+\.js)"/,
  )?.[1]
  if (!entry) throw new Error('Expected the Kettu direct web build with a local entry script')
  await regular(join(source, 'assets', entry))
  await mkdir(dirname(destination), { recursive: true })
  const stage = await mkdtemp(join(dirname(destination), '.web-'))
  try {
    for (const name of files) await copyFile(join(source, name), join(stage, name))
    for (const name of directories) await copyTree(join(source, name), join(stage, name))
    await rename(stage, destination)
  } finally {
    await rm(stage, { recursive: true, force: true })
  }
}

async function present(directory) {
  try {
    await lstat(directory)
    return true
  } catch (error) {
    if (error.code !== 'ENOENT') throw error
    return false
  }
}

export async function copyViewerBundle(source, destination) {
  await regular(source, true)
  const entries = ['document', 'slides', 'sheet']
  const required = ['parts.json', ...entries.flatMap((name) => [name + '.js', name + '.css'])]
  for (const file of required) await regular(join(source, file))
  for (const dir of ['assets', 'chunks']) await regular(join(source, dir), true)
  await mkdir(dirname(destination), { recursive: true })
  const stage = await mkdtemp(join(dirname(destination), '.viewers-'))
  try {
    for (const file of required) await copyFile(join(source, file), join(stage, file))
    for (const file of await readdir(source)) {
      if (!/^lib\d*\.css$/.test(file)) continue
      await regular(join(source, file))
      await copyFile(join(source, file), join(stage, file))
    }
    for (const dir of ['assets', 'chunks']) await copyTree(join(source, dir), join(stage, dir))
    await rename(stage, destination)
  } finally {
    await rm(stage, { recursive: true, force: true })
  }
}

export async function installWeb(source, destination = build) {
  const viewers = join(dirname(source), 'viewers')
  const hasViewers = await present(viewers)
  const webTarget = join(destination, 'web')
  const viewerTarget = join(destination, 'viewers')
  if ((await present(webTarget)) || (hasViewers && (await present(viewerTarget)))) {
    throw new Error('Move the previous web and viewers builds aside before importing')
  }
  await copyWebBundle(source, webTarget)
  if (!hasViewers) return
  try {
    await copyViewerBundle(viewers, viewerTarget)
  } catch (error) {
    await rm(webTarget, { recursive: true, force: true })
    throw error
  }
}

export async function copyInstalledWeb(runtime, directory = build) {
  const standard = join(directory, 'web')
  const installed = (await present(standard)) ? standard : join(directory, 'desktop-web')
  if (await present(installed)) {
    await copyWebBundle(installed, join(runtime, 'web'))
  } else {
    console.log('Packaging without a LAN web client. See native/desktop/README.md to include it.')
  }
  const viewers = join(directory, 'viewers')
  if (await present(viewers)) await copyViewerBundle(viewers, join(runtime, 'viewers'))
}

if (process.argv[1] && resolve(process.argv[1]) === main) {
  if (process.argv.length !== 3) throw new Error('Pass the built Kettu out/web directory')
  await installWeb(resolve(process.argv[2]))
  console.log('Installed the web bundle for desktop and daemon builds.')
}
