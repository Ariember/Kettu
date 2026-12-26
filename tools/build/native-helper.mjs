import { execFile } from 'node:child_process'
import { chmod, copyFile, mkdir } from 'node:fs/promises'
import { basename, join } from 'node:path'
import process from 'node:process'
import { promisify } from 'node:util'

const run = promisify(execFile)

// The live launcher reserves stdout for protocol frames. Only the CLI prints status.
export async function buildNativeHelper(crate, destination, diagnostics) {
  const name = 'kettu-' + basename(crate)
  const { stdout, stderr } = await run(
    'cargo',
    ['build', '--release', '--locked', '--message-format=json-render-diagnostics'],
    { cwd: crate, windowsHide: true },
  )
  if (stderr) diagnostics?.write(stderr)
  // Cargo can place the binary outside the crate or under a target triple.
  const artifact = stdout
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line))
    .find(
      (event) =>
        event.reason === 'compiler-artifact' && event.target.name === name && event.executable,
    )
  if (!artifact) throw new Error(`Cargo did not produce ${name}`)

  await mkdir(destination, { recursive: true })
  const output = join(destination, basename(artifact.executable))
  await copyFile(artifact.executable, output)
  await chmod(output, 0o755)
  return output
}

export async function runNativeHelperCli(crate) {
  const helper = basename(crate)
  const destination = process.argv[2]
  if (!destination) {
    console.error(`usage: node native/${helper}/build.mjs <destination directory>`)
    process.exitCode = 2
    return
  }
  try {
    const output = await buildNativeHelper(crate, destination, process.stderr)
    console.log(`${basename(output)} -> ${output}`)
  } catch (error) {
    if (error.code === 'ENOENT' && error.path === 'cargo') {
      console.error(`cargo was not found on PATH; install Rust to build kettu-${helper}`)
    } else {
      console.error(error.message)
    }
    process.exitCode = typeof error.code === 'number' ? error.code : 1
  }
}
