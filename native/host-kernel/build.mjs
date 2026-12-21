import { execFile } from 'node:child_process'
import { copyFile, mkdir } from 'node:fs/promises'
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
