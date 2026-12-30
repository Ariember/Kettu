// Standalone service checks run directly from source, without the live bundle's
// adjacent addon. Share one immutable image across all imports in this process.
import { resolve } from 'node:path'
import { createRunnableDevEnvironment, resolveConfig, runnerImport as importModule } from 'vite'
import { testKernelDefines } from '../../host-kernel/build.mjs'

let kernel

export async function runnerImport(entry, options) {
  const define = await (kernel ??= testKernelDefines())
  return importModule(entry, { ...options, define: { ...options?.define, ...define } })
}

// runnerImport closes its module runner as soon as the entry loads. Services also
// import handlers on the first request, so keep this runner until the checks finish.
export async function withHostModules(check, { define, plugins } = {}) {
  const config = await resolveConfig(
    {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
      define: define ?? (await (kernel ??= testKernelDefines())),
      plugins,
      logLevel: 'silent',
    },
    'serve',
  )
  const environment = createRunnableDevEnvironment('ssr', config, { hot: false })
  try {
    await environment.init()
    await check((file) =>
      environment.runner.import(file.startsWith('\0') ? file : resolve(import.meta.dirname, file)),
    )
  } finally {
    await environment.close()
  }
}
