// Standalone Vite build for GPUI's development-only `--test-host` stdio adapter.
// Emits artifacts solely into `out/desktop-preview/` (gitignored under `out/`).

import { resolve } from 'node:path'
import process from 'node:process'
import { fileURLToPath, URL } from 'node:url'
import { defineConfig, type Plugin } from 'vite'
import { testKernelDefines } from '../../host-kernel/build.mjs'
import { csstreeInlineData } from '../../../tools/build/csstree-inline-data'
import { pageRuntime } from '../../../tools/build/page-runtime'
import { ssh2PureJs } from '../../../tools/build/ssh2-pure-js'

const root = fileURLToPath(new URL('../../..', import.meta.url))
const PREVIEW_OUT_SUBDIR_RE = /^desktop-preview(?:-[a-z0-9][a-z0-9-]{0,24})?$/

function resolvePreviewOutSubdir(): string {
  const raw = process.env.KETTU_PREVIEW_OUT_SUBDIR
  if (raw === undefined || raw === '') return 'desktop-preview'
  if (!PREVIEW_OUT_SUBDIR_RE.test(raw)) {
    throw new Error('Invalid KETTU_PREVIEW_OUT_SUBDIR')
  }
  return raw
}

const outSubdir = resolvePreviewOutSubdir()

function noElectron(): Plugin {
  return {
    name: 'kettu:preview-no-electron',
    enforce: 'pre',
    resolveId(id, importer) {
      if (id === 'electron' || id.startsWith('electron/')) {
        this.error(`${importer ?? 'An entry'} imports ${id}, which preview test-host runs without`)
      }
      return null
    },
  }
}

// `src/agent-host/testing/temp.ts` imports `onTestFinished` from `vitest`; stubbing it keeps the
// preview bundle tiny and free of Vitest's runtime while `test-host.ts` manages its own temp dir.
function vitestStub(): Plugin {
  const VIRTUAL_ID = '\0kettu:preview-vitest-stub'
  return {
    name: 'kettu:preview-vitest-stub',
    enforce: 'pre',
    resolveId(id) {
      return id === 'vitest' ? VIRTUAL_ID : null
    },
    load(id) {
      return id === VIRTUAL_ID ? 'export const onTestFinished = () => {}\n' : null
    },
  }
}

export default defineConfig({
  root,
  define: await testKernelDefines(),
  logLevel: 'warn',
  resolve: { alias: { '@shared': resolve(root, 'src/shared') } },
  ssr: { noExternal: true },
  plugins: [
    noElectron(),
    vitestStub(),
    ssh2PureJs(),
    csstreeInlineData(),
    pageRuntime(resolve(root, 'src/shared/artifact-runtime/runtime.ts')),
  ],
  build: {
    ssr: true,
    outDir: resolve(root, 'out', outSubdir),
    emptyOutDir: true,
    minify: false,
    rolldownOptions: {
      // These CommonJS entries are also loaded independently by the verifier.
      // Keep shared helpers in chunks so a back edge cannot capture an
      // unfinished protocol export when live-client loads first.
      preserveEntrySignatures: 'strict',
      input: {
        'test-host': resolve(root, 'native/desktop/preview/test-host.ts'),
        replica: resolve(root, 'native/desktop/preview/replica.ts'),
        'live-client': resolve(root, 'native/desktop/preview/live-client.ts'),
        protocol: resolve(root, 'native/desktop/preview/protocol.ts'),
      },
      external: [/^node:/, /^node-datachannel(\/|$)/],
      output: {
        format: 'cjs',
        entryFileNames: '[name].cjs',
        chunkFileNames: 'chunks/[name]-[hash].cjs',
      },
    },
  },
})
