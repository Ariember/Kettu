import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  copyFile,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  rename,
  rm,
  writeFile,
} from 'node:fs/promises'
import { dirname, join, resolve } from 'node:path'
import process from 'node:process'
import { promisify } from 'node:util'

const run = promisify(execFile)
const crate = import.meta.dirname

// Both the desktop and the daemon ship the Rust kernel and its codecs.
export async function rustNotices(packages) {
  const entries = []
  for (const pkg of packages) {
    if (!pkg.source) continue
    const dir = dirname(pkg.manifest_path)
    const files = (await readdir(dir, { withFileTypes: true }))
      .filter((file) => file.isFile() && /^(licen[cs]e|notice|copying)([-._]|$)/i.test(file.name))
      .map((file) => file.name)
    if (pkg.license_file) files.push(pkg.license_file)
    if (pkg.name === 'gpui-intelligent-ui') files.push('THIRD_PARTY.md')
    entries.push(pkg.name + ' ' + pkg.version + '\n' + (pkg.license || pkg.license_file))
    for (const file of [...new Set(files)].sort()) {
      entries.push((await readFile(resolve(dir, file), 'utf8')).trim())
    }
  }
  return entries.join('\n\n') + '\n'
}

async function writeKernelNotices(destination) {
  const options = { cwd: crate, windowsHide: true, maxBuffer: 32 * 1024 * 1024 }
  const { stdout: version } = await run('rustc', ['-vV'], options)
  const target = process.env.CARGO_BUILD_TARGET || version.match(/^host: (.+)$/m)?.[1]
  if (!target) throw new Error('Could not determine the Rust target for kernel notices')
  const { stdout } = await run(
    'cargo',
    ['metadata', '--locked', '--offline', '--format-version=1', '--filter-platform', target],
    options,
  )
  await writeFile(
    join(destination, 'rust-notices.txt'),
    await rustNotices(JSON.parse(stdout).packages),
  )
}

// Read the artifact path from Cargo so CARGO_TARGET_DIR and target triples work.
export async function buildHostKernel(destination, { notices = false } = {}) {
  const { stdout } = await run(
    'cargo',
    ['build', '--locked', '--release', '--message-format=json-render-diagnostics'],
    { cwd: crate, windowsHide: true, maxBuffer: 16 * 1024 * 1024 },
  )
  const artifact = stdout
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line))
    .find(
      (event) => event.reason === 'compiler-artifact' && event.target.name === 'kettu_host_kernel',
    )
  const file = artifact?.filenames.find((name) => /\.(dll|dylib|so)$/.test(name))
  if (!file) throw new Error('Cargo did not produce the Kettu host kernel')
  await mkdir(destination, { recursive: true })
  await copyFile(file, join(destination, 'kettu-host.node'))
  await copyFile(join(crate, 'LICENSE-Pinara'), join(destination, 'LICENSE-Pinara'))
  if (notices) await writeKernelNotices(destination)
}

// Windows keeps the DLL mapped until process exit. Only publish a complete,
// immutable image, outside any per-run bundle that may be removed or rebuilt.
export async function publishHostKernel(file, directory) {
  const digest = async (path) =>
    createHash('sha256')
      .update(await readFile(path))
      .digest('hex')
  const hash = await digest(file)
  const target = join(directory, `kettu-host-${hash}.node`)
  try {
    await rename(file, target)
  } catch (error) {
    if (!['EEXIST', 'EACCES', 'EPERM', 'EBUSY'].includes(error.code)) throw error
    if ((await digest(target)) !== hash) throw error
  }
  return target
}

// Vitest, the isolated preview and its standalone checks use the same ABI as
// the packaged host. Cargo decides whether a rebuild is necessary.
export async function testKernelDefines() {
  const directory = join(crate, '../../out/host-kernel')
  await mkdir(directory, { recursive: true })
  const staging = await mkdtemp(join(directory, 'build-'))
  try {
    await buildHostKernel(staging)
    const file = await publishHostKernel(join(staging, 'kettu-host.node'), directory)
    return { __KETTU_KERNEL_FILE__: JSON.stringify(file) }
  } finally {
    await rm(staging, { recursive: true, force: true })
  }
}
