import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { copyFile, mkdir, mkdtemp, readFile, rename, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { promisify } from 'node:util'

const run = promisify(execFile)
const crate = import.meta.dirname

// Read the artifact path from Cargo so CARGO_TARGET_DIR and target triples work.
export async function buildHostKernel(destination) {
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
