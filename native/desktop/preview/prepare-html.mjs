// gpui-html resolves its helper next to the running executable, including the test harness.
import { execFileSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { dirname, join } from 'node:path'
import process from 'node:process'
import { buildScriptHost, htmlVersion, publishScriptHost, scriptHostName } from './package-html.mjs'
import { testDesktop } from './test-executable.mjs'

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

if (profile === 'test') {
  await testDesktop(process.argv.slice(3), helper)
} else {
  await publishScriptHost(helper, join(root, profile))
}
