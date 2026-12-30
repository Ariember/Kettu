// Each of these suites has a standalone entry point. Keep its temporary profile,
// mocks and Vite module graph isolated from the live-client protocol checks.
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import path from 'node:path'
import process from 'node:process'

const suites = [
  'live-account-sync',
  'live-browser',
  'live-desktop-updates',
  'live-release-notes',
  'live-config-sync',
  'live-sync-hosts',
  'live-sync-secrets',
  'live-hosts',
  'live-host-options',
  'live-host-files',
  'live-hosting',
  'live-fleet-updates',
  'live-providers',
  'live-agent-signin',
  'live-agent-folders',
  'live-agent-setup',
  'live-themes',
  'live-theme-edit',
  'live-theme-css',
  'live-theme-package',
  'live-roles',
  'live-memory',
  'live-workflows',
  'live-workflow-settings',
  'live-bots',
  'live-bot-channels',
  'live-reminders',
  'live-projects-folder-change',
  'live-ssh',
  'live-admin',
  'live-artifact-sharing',
  'live-diagnostics',
  'package-cua-driver',
  'package-html',
  'package-release',
  'package-web',
]

export async function verifySettingsSuites() {
  for (const suite of suites) {
    const child = spawn(process.execPath, [path.join(import.meta.dirname, suite + '.test.mjs')], {
      cwd: path.resolve(import.meta.dirname, '../../..'),
      stdio: 'inherit',
      windowsHide: true,
    })
    const [code, signal] = await once(child, 'close')
    if (code !== 0) throw new Error(suite + ' failed (' + (signal ?? code) + ')')
  }
}

if (import.meta.main) await verifySettingsSuites()
