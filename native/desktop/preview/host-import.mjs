// Standalone service checks run directly from source, without the live bundle's
// adjacent addon. Share one immutable image across all imports in this process.
import { runnerImport as importModule } from 'vite'
import { testKernelDefines } from '../../host-kernel/build.mjs'

let kernel

export async function runnerImport(entry, options) {
  const define = await (kernel ??= testKernelDefines())
  return importModule(entry, { ...options, define: { ...options?.define, ...define } })
}
