import js from '@eslint/js'
import eslintConfigPrettier from 'eslint-config-prettier/flat'
import { defineConfig, globalIgnores } from 'eslint/config'
import globals from 'globals'
import kettu from './tools/lint/one-way-out.mjs'
import tseslint from 'typescript-eslint'

const SDK_MESSAGE = 'Load the SDK with loadClaudeSdk from src/agent-host/claude/sdk.ts.'
const DESKTOP_MESSAGE = 'Keep the desktop native. The host services run under Node.js.'
const RESTRICTED_PATHS = [
  { name: '@anthropic-ai/claude-agent-sdk', message: SDK_MESSAGE },
  { name: 'electron', message: DESKTOP_MESSAGE },
]
const RESTRICTED_PATTERNS = [
  { group: ['@anthropic-ai/claude-agent-sdk/*'], message: SDK_MESSAGE },
  {
    group: ['electron/*', '@electron/*', '@electron-toolkit/*', 'electron-*'],
    message: DESKTOP_MESSAGE,
  },
]

export default defineConfig([
  {
    // The host's and the daemon's requests take the proxy from one place each. The files left out
    // are that place and what it is made of: the proxy's own check, and the transports that are
    // handed the way out.
    files: ['src/agent-host/**/*.ts', 'src/daemon/**/*.ts'],
    ignores: [
      '**/*.test.ts',
      'src/agent-host/testing/**',
      'src/agent-host/network.ts',
      'src/agent-host/proxy-{fetch,resolve,health}.ts',
      'src/agent-host/plugin-runtime/{http-open,ws}.ts',
      'src/daemon/proxy.ts',
    ],
    plugins: { kettu },
    rules: { 'kettu/one-way-out': 'error' },
  },
  globalIgnores(['out', 'dist', '.worktrees']),
  {
    files: ['**/*.{ts,mts,mjs}'],
    extends: [js.configs.recommended, tseslint.configs.recommended],
  },
  {
    files: [
      'vitest.config.mts',
      'vite.daemon.config.mts',
      'src/host-services/**/*.ts',
      'src/agent-host/**/*.ts',
      'src/device-host/**/*.ts',
      'native/desktop/preview/**/*.{ts,mts,mjs}',
      'src/terminal-host/**/*.ts',
      'src/plugin-host/**/*.ts',
      'src/remote-host/**/*.ts',
      'src/daemon/**/*.ts',
      'tools/**/*.{ts,mjs}',
      'packages/plugin-api/**/*.mjs',
    ],
    languageOptions: { globals: globals.node },
  },
  {
    // The Claude Agent SDK's license grants no right to ship it, so Kettu installs it on first use
    // and loads it from there with its own types; an import would bundle it or need it installed.
    files: ['**/*.{ts,mts,mjs}'],
    rules: {
      'no-restricted-imports': [
        'error',
        { paths: RESTRICTED_PATHS, patterns: RESTRICTED_PATTERNS },
      ],
    },
  },
  eslintConfigPrettier,
])
