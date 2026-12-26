import { constants, enableCompileCache } from 'node:module'
import { join } from 'node:path'
import process from 'node:process'

// Only the installed host has a stable module path. Keep cached code out of
// roaming profiles, isolated test data and the environment inherited by agents.
const local = process.env.LOCALAPPDATA
if (
  process.platform === 'win32' &&
  local &&
  /^[a-z]:[\\/]/i.test(local) &&
  process.env.KETTU_GPUI_DATA_DIR === undefined &&
  process.env.NODE_COMPILE_CACHE === undefined
) {
  const cache = enableCompileCache(join(local, 'Kettu GPUI', 'Code Cache'))
  if (cache.status === constants.compileCacheStatus.FAILED) {
    process.stderr.write('Host code cache unavailable. Loading from source.\n')
  }
}

// The host entry must load after the cache is enabled, next to its workers.
void import('./live-host')
  .then(({ startLiveHost }) => startLiveHost())
  .catch(() => {
    process.exitCode = 1
    process.stdout.write(JSON.stringify({ v: 1, op: 'error', error: 'host_start_failed' }) + '\n')
  })
