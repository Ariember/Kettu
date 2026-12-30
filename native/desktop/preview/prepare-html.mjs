// gpui-html resolves its helper next to the running executable, including the test harness.
import { execFileSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { dirname, join } from 'node:path'
import process from 'node:process'
import { buildScriptHost, htmlVersion, publishScriptHost, scriptHostName } from './package-html.mjs'

const profile = process.argv[2]
if (!['debug', 'release', 'test'].includes(profile)) throw new Error('Unknown desktop profile')
const options = {
  cwd: dirname(import.meta.dirname),
  encoding: 'utf8',
  windowsHide: true,
  maxBuffer: 32 * 1024 * 1024,
}
const metadata = ['metadata', '--locked', '--format-version=1']
const project = JSON.parse(execFileSync('cargo', [...metadata, '--no-deps'], options))
const target = process.env.CARGO_BUILD_TARGET ?? ''
const root = join(project.target_directory, target)
const cache = join(
  root,
  'html-script-host',
  process.platform + '-' + process.arch,
  htmlVersion(project),
)
const helper = join(cache, scriptHostName)
if (!existsSync(helper)) {
  const host = target || execFileSync('rustc', ['-vV'], options).match(/^host: (.+)$/m)?.[1]
  if (!host) throw new Error('Could not determine the HTML script host target')
  const resolved = execFileSync('cargo', [...metadata, '--filter-platform', host], options)
  await buildScriptHost(JSON.parse(resolved), host, cache)
}
function testDirectory() {
  // Cargo can place test executables in a per-unit build directory.
  const messages = execFileSync(
    'cargo',
    [
      'test',
      '--locked',
      '--no-run',
      '--features',
      'visual-tests',
      '--bin',
      'kettu-desktop',
      '--message-format=json-render-diagnostics',
    ],
    { ...options, stdio: ['ignore', 'pipe', 'inherit'] },
  )
  for (const line of messages.trim().split(/\r?\n/)) {
    const item = JSON.parse(line)
    if (
      item.reason === 'compiler-artifact' &&
      item.target.name === 'kettu-desktop' &&
      item.profile.test &&
      item.executable
    ) {
      return dirname(item.executable)
    }
  }
  throw new Error('Could not locate the desktop test executable')
}

const directory = profile === 'test' ? testDirectory() : join(root, profile)
await publishScriptHost(helper, directory)
