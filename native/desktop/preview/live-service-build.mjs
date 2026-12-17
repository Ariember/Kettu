import { rmSync } from 'node:fs'
import { mkdir, mkdtemp } from 'node:fs/promises'
import { join } from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL, URL } from 'node:url'

const preview = fileURLToPath(new URL('.', import.meta.url))
const output = join(preview, '../../../out/desktop-live')

export async function buildLiveBundle(check = false) {
  // A second launcher must not overwrite the first host's lazy workers, even before locking.
  await mkdir(output, { recursive: true })
  const outDir = await mkdtemp(join(output, 'run-'))
  process.once('exit', () => {
    try {
      rmSync(outDir, { recursive: true, force: true })
    } catch {
      process.stderr.write('Live bundle cleanup failed.\n')
    }
  })
  const { build } = await import('vite')
  await build({
    configFile: join(preview, 'vite.live.config.mts'),
    mode: check ? 'service-check' : 'production',
    logLevel: 'silent',
    build: { outDir },
  })
  return pathToFileURL(join(outDir, check ? 'live-service.cjs' : 'live-host.cjs')).href
}
