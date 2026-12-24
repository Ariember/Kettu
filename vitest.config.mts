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
    setupFiles: ['tools/testing/wait-longer.mts'],
    // A wait ends as soon as its condition holds, so a long one costs a passing test nothing and
    // keeps a busy machine from failing it. `vi.waitFor` and `vi.waitUntil` get the same in
    // tools/testing/wait-longer.mts. A test and a hook have longer, so the wait is what reports.
    expect: { poll: { timeout: 10_000 } },
    testTimeout: 15_000,
    hookTimeout: 15_000,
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
