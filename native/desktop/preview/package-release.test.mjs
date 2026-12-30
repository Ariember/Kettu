import assert from 'node:assert/strict'
import console from 'node:console'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { parse } from 'yaml'
import {
  checkCi,
  installerArtifact,
  releasePlan,
  uploadRelease,
} from '../../../tools/workflow/release.mjs'

const env = {
  GITHUB_REF: 'refs/heads/main',
  GITHUB_REPOSITORY: 'owner/repo',
  GITHUB_SHA: 'a'.repeat(40),
  VERSION: '1.2.3',
  TARGET: 'win32-x64',
  CHANNEL: 'stable',
  PUBLISH: 'false',
}
const desktop = releasePlan({ ...env, VERSION: '' })
assert.deepEqual(desktop.include, [{ target: 'win32-x64', os: 'windows-latest' }])
const all = releasePlan({ ...env, TARGET: 'all' })
assert.deepEqual(all.include, [
  { target: 'win32-x64', os: 'windows-latest' },
  { target: 'win32-arm64', os: 'windows-11-arm' },
  { target: 'darwin-arm64', os: 'macos-latest' },
  { target: 'darwin-x64', os: 'macos-26-intel' },
  { target: 'linux-x64', os: 'ubuntu-24.04' },
  { target: 'linux-arm64', os: 'ubuntu-24.04-arm' },
])
const workflow = parse(
  readFileSync(resolve(import.meta.dirname, '../../../.github/workflows/release.yml'), 'utf8'),
)
const targetInput = workflow.on.workflow_dispatch.inputs.target
assert.equal(targetInput.default, 'win32-x64')
assert.deepEqual(targetInput.options, [
  ...all.include.map(({ target }) => target),
  'all',
  'full-signed',
])
for (const entry of all.include) {
  assert.deepEqual(releasePlan({ ...env, TARGET: entry.target }).include, [entry])
}
const custom = releasePlan({
  ...env,
  TARGET: 'all',
  MACOS_RUNNER: 'mac-arm',
  MACOS_INTEL_RUNNER: 'mac-intel',
  LINUX_RUNNER: 'linux-amd',
  LINUX_ARM_RUNNER: 'linux-arm',
})
assert.deepEqual(
  custom.include.slice(2).map(({ os }) => os),
  ['mac-arm', 'mac-intel', 'linux-amd', 'linux-arm'],
)
assert.throws(() => releasePlan({ ...env, TARGET: 'full-signed' }), /UPDATE_SIGNING_KEY/)
assert.deepEqual(releasePlan({ ...env, TARGET: 'full-signed', HAS_SIGNING_KEY: 'true' }), all)
assert.throws(() => releasePlan({ ...env, GITHUB_REF: 'refs/heads/rust' }), /main/)
assert.throws(() => releasePlan({ ...env, TARGET: 'darwin-ia32' }), /target/)
assert.throws(() => releasePlan({ ...env, TARGET: 'linux-arm' }), /target/)
assert.throws(() => releasePlan({ ...env, TARGET: 'invalid' }), /target/)
assert.throws(() => releasePlan({ ...env, VERSION: '', PUBLISH: 'true' }), /version/)
for (const VERSION of ['v1.2.3', '1.2', '01.2.3', '1.2.3\nextra']) {
  assert.throws(() => releasePlan({ ...env, VERSION }), /version/)
}

const ci = {
  head_sha: env.GITHUB_SHA,
  head_branch: 'main',
  event: 'push',
  status: 'completed',
  conclusion: 'success',
  html_url: 'https://github.com/owner/repo/actions/runs/1',
}
const runs = (...workflow_runs) => JSON.stringify({ workflow_runs })
let pending = true
const passed = await checkCi(
  env,
  (args) => {
    assert.deepEqual(args, [
      'api',
      `repos/{owner}/{repo}/actions/workflows/ci.yml/runs?branch=main&event=push&head_sha=${env.GITHUB_SHA}&per_page=1`,
    ])
    return runs(pending ? { ...ci, status: 'in_progress', conclusion: null } : ci)
  },
  async () => {
    assert(pending)
    pending = false
  },
)
assert.equal(passed, ci.html_url)
assert(!pending)
await assert.rejects(
  checkCi(env, () => runs()),
  /No main push/,
)
for (const change of [
  { head_sha: 'b'.repeat(40) },
  { head_branch: 'dev' },
  { event: 'pull_request' },
]) {
  await assert.rejects(
    checkCi(env, () => runs({ ...ci, ...change })),
    /No main push/,
  )
}
for (const conclusion of ['failure', 'cancelled', 'skipped']) {
  await assert.rejects(
    checkCi(env, () => runs({ ...ci, conclusion })),
    /CI ended/,
  )
}

const files = ['Oinas-1.2.3-x64-setup.exe', 'sha256sums.txt']
assert.deepEqual(
  all.include.map((entry) => [entry.target, installerArtifact(entry.target, '1.2.3')]),
  [
    ['win32-x64', 'Oinas-1.2.3-x64-setup.exe'],
    ['win32-arm64', 'Oinas-1.2.3-arm64-setup.exe'],
    ['darwin-arm64', 'Oinas-1.2.3-arm64.dmg'],
    ['darwin-x64', 'Oinas-1.2.3-x64.dmg'],
    ['linux-x64', 'Oinas-1.2.3-amd64.deb'],
    ['linux-arm64', 'Oinas-1.2.3-arm64.deb'],
  ],
)
assert.throws(() => installerArtifact('invalid', '1.2.3'), /target/)
assert.throws(() => installerArtifact('win32-x64', 'v1.2.3'), /version/)
const calls = []
function record(...releases) {
  calls.length = 0
  return (args) => {
    calls.push(args)
    if (args[0] !== 'api') return ''
    return releases.map((release) => JSON.stringify({ tag: 'v1.2.3', ...release })).join('\n')
  }
}
uploadRelease(env, files, record())
assert.equal(calls.length, 2)
assert.deepEqual(calls[1].slice(0, 4), ['release', 'create', 'v1.2.3', '--draft'])
assert(calls[1].includes(env.GITHUB_SHA))
assert.equal(calls[1][calls[1].indexOf('--title') + 1], 'Oinas 1.2.3')
assert(calls[1].some((arg) => arg.includes('Install Oinas')))
const notes = () => calls[1][calls[1].indexOf('--notes') + 1]
assert(notes().startsWith('> [!IMPORTANT]'))
assert(notes().includes('不会自动迁移'))
assert(notes().includes('do not transfer automatically'))
assert(calls[1].includes('--prerelease=false'))
assert.deepEqual(
  calls[1].slice(-2),
  files.map((file) => 'release/' + file),
)
const installers = all.include.map(({ target }) => installerArtifact(target, env.VERSION))
uploadRelease(env, [...installers, 'sha256sums.txt'], record())
assert.deepEqual(
  calls[1].slice(-7),
  [...installers, 'sha256sums.txt'].map((file) => 'release/' + file),
)
assert(calls[1].some((arg) => arg.includes('not notarized')))

const publish = { ...env, CHANNEL: 'beta', PUBLISH: 'true', NOTES: 'Changes\nMore details' }
const draft = { draft: true, assets: files }
const oldRelease = { tag: 'v1.2.0', draft: false, assets: ['Kettu-1.2.0-x64-setup.exe'] }
const beta = {
  tag: 'v1.2.1',
  draft: false,
  prerelease: true,
  assets: ['Oinas-1.2.1-x64-setup.exe'],
}
uploadRelease(publish, files, record(draft, beta, oldRelease))
assert(notes().startsWith('> [!IMPORTANT]'))
assert(calls[1].includes('--prerelease=true'))
assert(calls[1].some((arg) => arg.endsWith(publish.NOTES)))
assert.deepEqual(calls[2].slice(0, 3), ['release', 'upload', 'v1.2.3'])
assert.deepEqual(calls[3], ['release', 'edit', 'v1.2.3', '--draft=false'])
uploadRelease(env, files, record({ ...beta, prerelease: false }, oldRelease))
assert(!notes().includes('Kettu GPUI'))
assert.throws(() => uploadRelease(env, files, record({ draft: false })), /published/)
assert.equal(calls.length, 1)
assert.throws(
  () => uploadRelease(env, files, record({ draft: true, assets: ['old.zip'] })),
  /other assets/,
)
assert.equal(calls.length, 1)
const run = record(draft)
assert.throws(
  () =>
    uploadRelease(publish, files, (args) => {
      if (args[1] === 'upload') throw new Error('Upload failed')
      return run(args)
    }),
  /Upload failed/,
)
assert(!calls.some((args) => args.includes('--draft=false')))
console.log('Desktop release targets, drafts, publication and failure handling passed.')
