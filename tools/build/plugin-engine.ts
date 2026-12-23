import { readFile } from 'node:fs/promises'
import { createRequire } from 'node:module'
import type { Plugin } from 'vite'

// Both Node launchers pass the on-disk module to the isolated plugin process.
export function pluginEngine(): Plugin {
  const file = createRequire(import.meta.url).resolve('@jitl/quickjs-wasmfile-release-sync/wasm')
  return {
    name: 'kettu:plugin-engine',
    async generateBundle() {
      this.emitFile({ type: 'asset', fileName: 'quickjs.wasm', source: await readFile(file) })
    },
  }
}
