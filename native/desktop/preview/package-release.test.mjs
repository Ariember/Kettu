import assert from 'node:assert/strict'
import console from 'node:console'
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
assert.equal(all.include.length, 2)
for (const entry of all.include) {
  assert.deepEqual(releasePlan({ ...env, TARGET: entry.target }).include, [entry])
}
assert.throws(() => releasePlan({ ...env, TARGET: 'full-signed' }), /UPDATE_SIGNING_KEY/)
assert.deepEqual(releasePlan({ ...env, TARGET: 'full-signed', HAS_SIGNING_KEY: 'true' }), all)
assert.throws(() => releasePlan({ ...env, GITHUB_REF: 'refs/heads/rust' }), /main/)
assert.throws(() => releasePlan({ ...env, TARGET: 'darwin-arm64' }), /target/)
assert.throws(() => releasePlan({ ...env, TARGET: 'linux-x64' }), /target/)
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

const files = ['Kettu-1.2.3-x64-setup.exe', 'sha256sums.txt']
assert.deepEqual(
  all.include.map((entry) => [entry.target, installerArtifact(entry.target, '1.2.3')]),
  [
    ['win32-x64', 'Kettu-1.2.3-x64-setup.exe'],
    ['win32-arm64', 'Kettu-1.2.3-arm64-setup.exe'],
  ],
)
assert.throws(() => installerArtifact('invalid', '1.2.3'), /target/)
assert.throws(() => installerArtifact('win32-x64', 'v1.2.3'), /version/)
const calls = []
function record(previous) {
  calls.length = 0
  return (args) => {
    calls.push(args)
    return args[0] === 'api' && previous ? JSON.stringify(previous) : ''
  }
}
uploadRelease(env, files, record())
assert.equal(calls.length, 2)
assert.deepEqual(calls[1].slice(0, 4), ['release', 'create', 'v1.2.3', '--draft'])
assert(calls[1].includes(env.GITHUB_SHA))
assert(calls[1].includes('--prerelease=false'))
assert.deepEqual(
  calls[1].slice(-2),
  files.map((file) => 'release/' + file),
)

const publish = { ...env, CHANNEL: 'beta', PUBLISH: 'true', NOTES: 'Changes\nMore details' }
const draft = { draft: true, assets: files }
uploadRelease(publish, files, record(draft))
assert(calls[1].includes('--prerelease=true'))
assert(calls[1].some((arg) => arg.endsWith(publish.NOTES)))
assert.deepEqual(calls[2].slice(0, 3), ['release', 'upload', 'v1.2.3'])
assert.deepEqual(calls[3], ['release', 'edit', 'v1.2.3', '--draft=false'])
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
