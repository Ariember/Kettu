import { createRequire } from 'node:module'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { buildLiveBundle } from './live-service-build.mjs'

function fail(code) {
  const frame = JSON.stringify({ v: 1, op: 'error', error: code }) + '\n'
  process.stdout.once('error', () => process.exit(1))
  process.stdout.write(frame, () => process.exit(1))
}

async function run() {
  // The window can close while Vite is still loading. Observe EOF without
  // consuming input. Once the host starts it must flush its stores on exit.
  const closedBeforeStart = () => process.exit(0)
  process.stdin.once('end', closedBeforeStart)
  process.stdin.once('readable', () => process.stdin.read(0))
  let start
  try {
    // Use the same CommonJS loader as the packaged host. An ESM import first
    // scans the entire bundle a second time to discover named exports.
    const entry = fileURLToPath(await buildLiveBundle())
    start = createRequire(import.meta.url)(entry).startLiveHost
  } catch {
    return fail('build_failed')
  } finally {
    process.stdin.off('end', closedBeforeStart)
  }
  try {
    await start()
  } catch (error) {
    fail(error?.code === 'profile_busy' ? 'profile_busy' : 'host_start_failed')
  }
}

await run()
