import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'
import { csstreeInlineData } from '../../../tools/build/csstree-inline-data'
import { pageRuntime } from '../../../tools/build/page-runtime'
import { ssh2PureJs } from '../../../tools/build/ssh2-pure-js'

const root = fileURLToPath(new URL('../../..', import.meta.url))
const source = (file: string): string => resolve(root, 'src/agent-host', file)

export default defineConfig(({ mode }) => {
  const entry = mode === 'service-check' ? 'live-service' : 'live-host'
  return {
    root,
    envDir: false,
    logLevel: 'silent',
    resolve: { alias: { '@shared': resolve(root, 'src/shared') } },
    ssr: { noExternal: true },
    plugins: [
      {
        name: 'kettu:live-local-only',
        enforce: 'pre',
        resolveId(id) {
          if (/^(electron|vitest)(\/|$)/.test(id)) this.error('Unsupported live dependency')
        },
        moduleParsed({ id }) {
          if (
            /[/\\]src[/\\](agent-host[/\\]testing[/\\]|remote-host[/\\](node-main|index)\.ts$)/.test(
              id,
            )
          ) {
            this.error('Unsupported live module')
          }
        },
      },
      ssh2PureJs(),
      csstreeInlineData(),
      pageRuntime(resolve(root, 'src/shared/artifact-runtime/runtime.ts')),
    ],
    build: {
      ssr: true,
      outDir: resolve(root, 'out/desktop-live'),
      emptyOutDir: false,
      minify: false,
      rolldownOptions: {
        input: {
          [entry]: resolve(root, 'native/desktop/preview', entry + '.ts'),
          'thread-worker': source('threads/worker.ts'),
          'usage-worker': source('usage/worker.ts'),
          'agy-worker': source('acp/agy-worker.ts'),
          'session-router': source('session-router/router.ts'),
          'cline-host': source('cline/cline-host.ts'),
        },
        external: [/^node:/, 'node-pty', /^node-datachannel(\/|$)/],
        output: {
          format: 'cjs',
          entryFileNames: '[name].cjs',
          chunkFileNames: 'chunks/[name]-[hash].cjs',
        },
      },
    },
  }
})
