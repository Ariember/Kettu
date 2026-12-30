import { join } from 'node:path'
import { workerData } from 'node:worker_threads'
import { build } from 'vite'

const { bundle, check } = workerData
await build({
  configFile: join(import.meta.dirname, 'vite.live.config.mts'),
  mode: check ? 'service-check' : 'production',
  logLevel: 'silent',
  build: { outDir: bundle },
})
