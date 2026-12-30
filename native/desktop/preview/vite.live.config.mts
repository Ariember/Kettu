import { existsSync } from 'node:fs'
import { resolve } from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'
import { defineConfig, normalizePath, runnerImport } from 'vite'
import { csstreeInlineData } from '../../../tools/build/csstree-inline-data.ts'
import { pageRuntime } from '../../../tools/build/page-runtime.ts'
import { pluginEngine } from '../../../tools/build/plugin-engine.ts'
import { ssh2PureJs } from '../../../tools/build/ssh2-pure-js.ts'
import {
  agentMarkNotice,
  standaloneThirdPartyNotices,
} from '../../../tools/build/third-party-notices.ts'
import { deviceHelperNotices, resolveDevicePackages } from './package-devices.mjs'
import { resolvePeerPackages } from './package-peers.mjs'

const root = fileURLToPath(new URL('../../..', import.meta.url))
const source = (file: string): string => resolve(root, 'src/agent-host', file)

const alias = { '@shared': resolve(root, 'src/shared') }
// Resolve the built-in palettes once without retaining the token sheet in V8.
const { module: colors } = await runnerImport<typeof import('./live-theme-colors')>(
  resolve(root, 'native/desktop/preview/live-theme-colors.ts'),
  { resolve: { alias } },
)

export default defineConfig(({ mode }) => {
  const packaged = mode === 'desktop'
  const entry = mode === 'service-check' ? 'live-service' : 'live-host'
  const hostEntry = normalizePath(resolve(root, 'native/desktop/preview', entry + '.ts'))
  const otherEntryModules = new Set<string>()
  return {
    root,
    envDir: false,
    logLevel: 'silent',
    define: {
      __KETTU_BUILTIN_COLORS__: JSON.stringify(colors.BUILTIN_COLORS),
      __KETTU_KERNEL_FILE__: JSON.stringify(
        !packaged && process.platform === 'win32' ? 'kettu-host.cjs' : 'kettu-host.node',
      ),
      __KETTU_GPUI_PACKAGED__: JSON.stringify(packaged),
      __KETTU_GPUI_WEB_DEV_ROOT__: JSON.stringify(
        packaged
          ? null
          : resolve(root, existsSync(resolve(root, 'out/web')) ? 'out/web' : 'out/desktop-web'),
      ),
    },
    resolve: { alias },
    ssr: { noExternal: true },
    plugins: [
      {
        name: 'kettu:live-local-only',
        enforce: 'pre',
        resolveId(id) {
          if (/^(electron|vitest|node-pty|@xterm\/xterm)(\/|$)/.test(id))
            this.error('Unsupported live dependency')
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
        // Keep the bootstrap and workers independent of the host's startup chunk.
        // Only follow static imports: desktop.ts loads the host after enabling the cache.
        buildEnd() {
          otherEntryModules.clear()
          for (const id of this.getModuleIds()) {
            if (id !== hostEntry && this.getModuleInfo(id)?.isEntry) otherEntryModules.add(id)
          }
          for (const id of otherEntryModules) {
            for (const dep of this.getModuleInfo(id)?.importedIds ?? []) otherEntryModules.add(dep)
          }
        },
      },
      ssh2PureJs(),
      csstreeInlineData(),
      pluginEngine(),
      pageRuntime(resolve(root, 'src/shared/artifact-runtime/runtime.ts')),
      packaged &&
        standaloneThirdPartyNotices(
          root,
          [
            ...(resolvePeerPackages({ root }).available ? ['node-datachannel'] : []),
            ...resolveDevicePackages({ root }).noticePackages,
            '@fontsource-variable/inter',
            '@fontsource-variable/manrope',
            '@fontsource-variable/jetbrains-mono',
            '@fontsource-variable/source-serif-4',
            '@hugeicons/core-free-icons',
            'country-flag-icons',
          ],
          [agentMarkNotice(root), ...deviceHelperNotices({ root })],
        ),
    ],
    build: {
      ssr: true,
      outDir: resolve(root, 'out/desktop-live'),
      emptyOutDir: false,
      minify: false,
      rolldownOptions: {
        input: {
          [entry]: hostEntry,
          ...(packaged ? { desktop: resolve(root, 'native/desktop/preview/desktop.ts') } : {}),
          'thread-worker': source('threads/worker.ts'),
          'usage-worker': source('usage/worker.ts'),
          'agy-worker': source('acp/agy-worker.ts'),
          'session-router': source('session-router/router.ts'),
          'cline-host': source('cline/cline-host.ts'),
          'plugin-host': resolve(root, 'src/plugin-host/node-main.ts'),
          'agents-cli': resolve(root, 'src/daemon/agents-cli-main.ts'),
          'device-worker': resolve(root, 'native/desktop/preview', 'device-worker.ts'),
        },
        external: [/^node:/, /^node-datachannel(\/|$)/],
        output: {
          format: 'cjs',
          // Avoid opening a separate CommonJS file for each combination of lazy consumers.
          codeSplitting: {
            groups: [
              {
                name: 'host-startup',
                tags: ['$initial'],
                minShareCount: 2,
                includeDependenciesRecursively: false,
                test: (id) =>
                  !otherEntryModules.has(id) && !id.endsWith('/preview/live-service.ts'),
              },
            ],
          },
          // One non-Latin-1 character makes V8 retain the whole host script as two-byte text.
          charset: 'ascii',
          comments: { jsdoc: false },
          // V8 retains source for the lifetime of each isolate, including shared chunks.
          // Keep observable names used by the error and service adapters.
          minify: {
            compress: { keepNames: { class: true, function: true } },
            mangle: { keepNames: true },
            codegen: true,
          },
          entryFileNames: '[name].cjs',
          chunkFileNames: 'chunks/[name]-[hash].cjs',
        },
      },
    },
  }
})
