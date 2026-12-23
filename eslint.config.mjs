import js from '@eslint/js'
import eslintConfigPrettier from 'eslint-config-prettier/flat'
import { defineConfig, globalIgnores } from 'eslint/config'
import globals from 'globals'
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
