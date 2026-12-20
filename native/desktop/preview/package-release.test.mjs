import assert from 'node:assert/strict'
import console from 'node:console'
import { installerArtifact, releasePlan, uploadRelease } from '../../../tools/workflow/release.mjs'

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
assert.equal(all.include.length, 6)
for (const entry of all.include) {
  assert.deepEqual(releasePlan({ ...env, TARGET: entry.target }).include, [entry])
}
assert.throws(() => releasePlan({ ...env, TARGET: 'full-signed' }), /UPDATE_SIGNING_KEY/)
assert.deepEqual(releasePlan({ ...env, TARGET: 'full-signed', HAS_SIGNING_KEY: 'true' }), all)
assert.throws(() => releasePlan({ ...env, GITHUB_REF: 'refs/heads/rust' }), /main/)
assert.throws(() => releasePlan({ ...env, TARGET: 'invalid' }), /target/)
assert.throws(() => releasePlan({ ...env, VERSION: '', PUBLISH: 'true' }), /version/)
for (const VERSION of ['v1.2.3', '1.2', '01.2.3', '1.2.3\nextra']) {
  assert.throws(() => releasePlan({ ...env, VERSION }), /version/)
}

const files = ['Kettu-1.2.3-x64-setup.exe', 'sha256sums.txt']
assert.deepEqual(
  all.include.map((entry) => [entry.target, installerArtifact(entry.target, '1.2.3')]),
  [
    ['win32-x64', 'Kettu-1.2.3-x64-setup.exe'],
    ['win32-arm64', 'Kettu-1.2.3-arm64-setup.exe'],
    ['darwin-arm64', 'Kettu-1.2.3-arm64.dmg'],
    ['darwin-x64', 'Kettu-1.2.3-x64.dmg'],
    ['linux-x64', 'Kettu-1.2.3-amd64.deb'],
    ['linux-arm64', 'Kettu-1.2.3-arm64.deb'],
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
