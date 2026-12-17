// Entry point for GPUI's development-only `--test-host` stdio adapter.
// Run from repository root: `node native/desktop/preview/run.mjs`

import path from 'node:path'
import process from 'node:process'
import { fileURLToPath, pathToFileURL, URL } from 'node:url'

const previewDir = fileURLToPath(new URL('.', import.meta.url))
const repoRoot = path.resolve(previewDir, '../../..')
const configFile = path.join(previewDir, 'vite.config.mts')
const PREVIEW_OUT_SUBDIR_RE = /^desktop-preview(?:-[a-z0-9][a-z0-9-]{0,24})?$/

function failStartup(code) {
  const frame = JSON.stringify({ v: 1, op: 'error', error: code }) + '\n'
  process.stdout.write(frame, 'utf8', () => {
    process.exit(1)
  })
}

const rawOutSubdir = process.env.KETTU_PREVIEW_OUT_SUBDIR
const outSubdir =
  rawOutSubdir === undefined || rawOutSubdir === '' ? 'desktop-preview' : rawOutSubdir

process.chdir(repoRoot)

if (!PREVIEW_OUT_SUBDIR_RE.test(outSubdir)) {
  failStartup('build_failed')
} else {
  const bundleFile = path.join(repoRoot, 'out', outSubdir, 'test-host.cjs')
  let loaded
  try {
    const { build } = await import('vite')
    await build({
      configFile,
      logLevel: 'silent',
    })
    loaded = await import(pathToFileURL(bundleFile).href)
  } catch {
    failStartup('build_failed')
  }

  if (loaded) {
    const start = loaded.startPreviewTestHost ?? loaded.default?.startPreviewTestHost
    if (typeof start !== 'function') {
      failStartup('host_start_failed')
    } else {
      try {
        await start()
      } catch {
        failStartup('host_start_failed')
      }
    }
  }
}
