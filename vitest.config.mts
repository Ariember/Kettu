import { resolve } from 'node:path'
import { defineConfig } from 'vitest/config'
import { testKernelDefines } from './native/host-kernel/build.mjs'
import { pageRuntime } from './tools/build/page-runtime.ts'
import { INTEGRATION_TESTS, ISOLATED_UNIT_TESTS } from './tools/testing/projects.mjs'

export default defineConfig({
  define: await testKernelDefines(),
  plugins: [pageRuntime(resolve('src/shared/artifact-runtime/runtime.ts'))],
  resolve: { alias: { '@shared': resolve('src/shared') } },
  test: {
    environment: 'node',
    // Cap local concurrency to half the machine's cores so full test runs stay fast without
    // exhausting memory or starving interactive apps on developer laptops.
    maxWorkers: process.env.CI ? undefined : '50%',
    projects: [
      {
        extends: true,
        test: {
          name: 'unit',
          include: ['src/**/*.test.ts'],
          exclude: [
            '**/node_modules/**',
            '**/.git/**',
            ...INTEGRATION_TESTS,
            ...ISOLATED_UNIT_TESTS,
          ],
          pool: 'threads',
          isolate: false,
        },
      },
      {
        extends: true,
        test: {
          name: 'isolated',
          include: ISOLATED_UNIT_TESTS,
          pool: 'threads',
          isolate: true,
        },
      },
      {
        extends: true,
        test: {
          name: 'integration',
          include: INTEGRATION_TESTS,
          pool: 'forks',
          isolate: true,
        },
      },
    ],
  },
})
