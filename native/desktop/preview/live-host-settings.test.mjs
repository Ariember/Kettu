// Verifies paired-host harnesses program projection, selection, reset, and
// use-found recovery through readHostSettings without leaking paths on list read.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import process from 'node:process'
import { runnerImport as viteRunnerImport } from 'vite'

const kernelOverride = process.env.KETTU_TEST_KERNEL_FILE
const runnerImport = kernelOverride
  ? (entry, opts) =>
      viteRunnerImport(entry, {
        ...opts,
        define: { ...opts?.define, __KETTU_KERNEL_FILE__: JSON.stringify(kernelOverride) },
      })
  : (await import('./host-import.mjs')).runnerImport

const options = {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}

const {
  module: { readHostSettings },
} = await runnerImport(path.join(import.meta.dirname, 'live-host-settings.ts'), options)
const {
  module: { hostSettingsPart },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/remote/host-admin.ts'),
  options,
)
const {
  module: { DEFAULT_SETTINGS },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/settings.ts'),
  options,
)
const {
  module: { PortRequestError },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'),
  options,
)

const HOST_ID = 'host-paired-1'
let generation = 7
const canaryPath = '/remote/secret-dir/zcode.cjs'
const foundOnPath = '/usr/local/bin/zcode'
let settings = structuredClone(DEFAULT_SETTINGS)
let rejectInvalidPath = false
let omitSetAgentBinary = false
let computerUseSupported = true
let legacyRemoteOmitData = false
const adminCalls = []

const statuses = [
  {
    id: 'zcode',
    name: 'ZCode',
    harnessId: 'zcode',
    harnessName: 'ZCode',
    isDefault: true,
    registered: true,
    state: 'ready',
    version: '1.2.0',
    program: { command: 'zcode', onPath: true },
    binaryCommand: 'zcode',
    binaryPath: canaryPath,
    binaryOverride: null,
    reason: null,
  },
  {
    id: 'pi',
    name: 'Pi',
    harnessId: 'pi',
    harnessName: 'Pi',
    isDefault: true,
    registered: true,
    state: 'ready',
    version: '0.5.0',
    program: null,
    binaryCommand: null,
    binaryOverride: null,
    reason: null,
  },
]

const hub = {
  updatesPort(hostId) {
    assert.equal(hostId, HOST_ID)
    return {
      generation,
      async info() {
        return {
          system: 'Windows 11 x64',
          computerUse: computerUseSupported,
          remoteDataControl: !legacyRemoteOmitData,
        }
      },
    }
  },
  settingsPort(hostId) {
    assert.equal(hostId, HOST_ID)
    const buildPart = () => {
      const part = hostSettingsPart(settings)
      if (!computerUseSupported) delete part.computerUse
      if (legacyRemoteOmitData) {
        delete part.remote.allowUserForwards
        delete part.remote.allowLanForwards
        delete part.remote.inbox
      }
      return part
    }
    const base = {
      generation,
      async get() {
        return buildPart()
      },
      async update(patch) {
        adminCalls.push(['update', patch])
        if (patch.agents?.zcode?.binaryPath === null) {
          const next = { ...settings.agents }
          delete next.zcode
          settings = { ...settings, agents: next }
          statuses[0].binaryOverride = null
          statuses[0].reason = null
        }
        if (patch.general) {
          settings = { ...settings, general: { ...settings.general, ...patch.general } }
        }
        if (patch.computerUse) {
          settings = {
            ...settings,
            computerUse: { ...settings.computerUse, ...patch.computerUse },
          }
        }
        if (patch.remote) {
          const { inbox, ...remoteRest } = patch.remote
          settings = {
            ...settings,
            remote: {
              ...settings.remote,
              ...remoteRest,
              ...(inbox ? { inbox: { ...settings.remote.inbox, ...inbox } } : {}),
            },
          }
        }
        return buildPart()
      },
    }
    if (!omitSetAgentBinary) {
      base.setAgentBinary = async (harnessId, filePath) => {
        adminCalls.push(['setAgentBinary', harnessId, filePath])
        if (rejectInvalidPath) {
          throw new PortRequestError({ code: 'invalid_params', message: 'not a runnable program' })
        }
        settings = {
          ...settings,
          agents: { ...settings.agents, [harnessId]: { binaryPath: filePath } },
        }
        statuses[0].binaryOverride = filePath
        statuses[0].reason = null
        return hostSettingsPart(settings)
      }
    }
    return base
  },
  port(hostId) {
    assert.equal(hostId, HOST_ID)
    return {
      async request(method) {
        assert.equal(method, 'agents.list')
        return structuredClone(statuses)
      },
    }
  },
}

const text = (v, limit) => (typeof v === 'string' && v.trim() ? v.trim().slice(0, limit) : null)

// 1. Plain list read exposes safe harness flags and NEVER leaks raw paths.
const listed = await readHostSettings(hub, HOST_ID, 'harnesses', undefined, text)
assert.equal(listed.program, undefined)
assert.equal(JSON.stringify(listed).includes('secret-dir'), false)
const zcodeField = listed.fields.find((f) => f.item === 'zcode')
assert.equal(zcodeField.editable, true)
assert.equal(zcodeField.canChooseProgram, true)
assert.equal(zcodeField.customProgram, undefined)
const piField = listed.fields.find((f) => f.item === 'pi')
assert.equal(piField.editable, undefined)

// 2. Explicit read returns WireHarnessProgram for that harness.
const inspected = await readHostSettings(
  hub,
  HOST_ID,
  'harnesses',
  { generation, key: 'harnesses.program', item: 'zcode', op: 'read' },
  text,
)
assert.equal(inspected.program.harnessId, 'zcode')
assert.equal(inspected.program.path, canaryPath)
assert.equal(inspected.program.canChoose, true)
assert.equal(inspected.program.customProgram, false)

// 3. Stale generation, extra fields, and retired harness are rejected.
await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'harnesses',
    { generation: generation - 1, key: 'harnesses.program', item: 'zcode', op: 'read' },
    text,
  ),
  { code: 'operation_restricted' },
)
await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'harnesses',
    { generation, key: 'harnesses.program', item: 'zcode', op: 'read', extra: 1 },
    text,
  ),
  { code: 'unexpected_field' },
)
await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'harnesses',
    { generation, key: 'harnesses.program', item: 'harn', op: 'read' },
    text,
  ),
  { code: 'invalid_request' },
)

// 4. Setting a remote Node CLI script persists via settings.setAgentBinary and updates fields.
const chosenScript = '/opt/zcode/bin/zcode.mjs'
const saved = await readHostSettings(
  hub,
  HOST_ID,
  'harnesses',
  { generation, key: 'harnesses.program', item: 'zcode', op: 'set', path: chosenScript },
  text,
)
assert.equal(saved.program.customProgram, true)
assert.equal(saved.program.path, chosenScript)
assert.equal(saved.fields.find((f) => f.item === 'zcode').customProgram, true)

// Host-side invalid_params rejection maps cleanly to invalid_path.
rejectInvalidPath = true
await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'harnesses',
    { generation, key: 'harnesses.program', item: 'zcode', op: 'set', path: '/tmp/readme.txt' },
    text,
  ),
  { code: 'invalid_path' },
)
rejectInvalidPath = false

// 5. Reset clears binaryPath via settings.update({ agents: { zcode: { binaryPath: null } } }).
const reset = await readHostSettings(
  hub,
  HOST_ID,
  'harnesses',
  { generation, key: 'harnesses.program', item: 'zcode', op: 'reset' },
  text,
)
assert.equal(reset.program.customProgram, false)
assert.equal(reset.fields.find((f) => f.item === 'zcode').customProgram, undefined)

// 6. Missing picked binary + found on PATH: rejects mismatched path with conflict, accepts exact found path.
statuses[0].binaryOverride = '/opt/deleted/zcode'
statuses[0].reason = {
  kind: 'cannot-run',
  why: 'missing',
  missing: { path: '/opt/deleted/zcode', found: foundOnPath },
}
const missingList = await readHostSettings(hub, HOST_ID, 'harnesses', undefined, text)
assert.equal(missingList.fields.find((f) => f.item === 'zcode').missingCustomProgram, true)
assert.equal(missingList.fields.find((f) => f.item === 'zcode').hasFoundProgram, true)
assert.equal(JSON.stringify(missingList).includes(foundOnPath), false)

await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'harnesses',
    { generation, key: 'harnesses.program', item: 'zcode', op: 'useFound', path: '/wrong/path' },
    text,
  ),
  { code: 'conflict' },
)
const usedFound = await readHostSettings(
  hub,
  HOST_ID,
  'harnesses',
  { generation, key: 'harnesses.program', item: 'zcode', op: 'useFound', path: foundOnPath },
  text,
)
assert.equal(usedFound.program.customProgram, true)
assert.equal(usedFound.program.path, foundOnPath)

// 7. Older host without setAgentBinary fails closed with unsupported_op.
omitSetAgentBinary = true
await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'harnesses',
    { generation, key: 'harnesses.program', item: 'zcode', op: 'set', path: chosenScript },
    text,
  ),
  { code: 'unsupported_op' },
)

assert.deepEqual(adminCalls, [
  ['setAgentBinary', 'zcode', chosenScript],
  ['setAgentBinary', 'zcode', '/tmp/readme.txt'],
  ['update', { agents: { zcode: { binaryPath: null } } }],
  ['setAgentBinary', 'zcode', foundOnPath],
])

// 8. Permissions section: HOST_SETTING_KEYS fields are editable, while
// computerUse.allowRemoteAgentAutomation stays strictly read-only.
adminCalls.length = 0
const perms = await readHostSettings(hub, HOST_ID, 'permissions', undefined, text)
for (const key of [
  'general.strict-permissions',
  'general.agent-passwords',
  'computer-use.enabled',
  'computer-use.pause-on-use',
]) {
  const field = perms.fields.find((f) => f.key === key)
  assert.ok(field, `expected ${key} in permissions`)
  assert.equal(field.editable, true, `${key} should be editable`)
}
const allowRemoteAuto = perms.fields.find(
  (f) => f.key === 'computer-use.allow-remote-agent-automation',
)
assert.deepEqual(allowRemoteAuto, {
  key: 'computer-use.allow-remote-agent-automation',
  value: false,
  editable: false,
})

const afterStrict = await readHostSettings(
  hub,
  HOST_ID,
  'permissions',
  { generation, key: 'general.strict-permissions', before: false, value: true },
  text,
)
assert.equal(afterStrict.fields.find((f) => f.key === 'general.strict-permissions')?.value, true)
const enablePasswords = { generation, key: 'general.agent-passwords', before: false, value: true }
for (const confirmation of [{}, { confirmed: false }, { confirmed: 'true' }]) {
  await assert.rejects(
    readHostSettings(hub, HOST_ID, 'permissions', { ...enablePasswords, ...confirmation }, text),
    { code: 'operation_restricted' },
  )
}
const afterPasswords = await readHostSettings(
  hub,
  HOST_ID,
  'permissions',
  { ...enablePasswords, confirmed: true },
  text,
)
assert.equal(afterPasswords.fields.find((f) => f.key === 'general.agent-passwords')?.value, true)
const afterCompOn = await readHostSettings(
  hub,
  HOST_ID,
  'permissions',
  { generation, key: 'computer-use.enabled', before: false, value: true },
  text,
)
assert.equal(afterCompOn.fields.find((f) => f.key === 'computer-use.enabled')?.value, true)
const afterPauseOff = await readHostSettings(
  hub,
  HOST_ID,
  'permissions',
  { generation, key: 'computer-use.pause-on-use', before: true, value: false },
  text,
)
assert.equal(afterPauseOff.fields.find((f) => f.key === 'computer-use.pause-on-use')?.value, false)

// READ_ONLY_HOST_SETTING_KEYS.computerUse.allowRemoteAgentAutomation cannot be changed remotely.
await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'permissions',
    { generation, key: 'computer-use.allow-remote-agent-automation', before: false, value: true },
    text,
  ),
  { code: 'operation_restricted' },
)
assert.deepEqual(adminCalls, [
  ['update', { general: { strictPermissions: true } }],
  ['update', { general: { agentPasswords: true } }],
  ['update', { computerUse: { enabled: true } }],
  ['update', { computerUse: { pauseOnUse: false } }],
])

// Headless daemon without part.computerUse hides computer-use.* fields and refuses edits.
computerUseSupported = false
const daemonPerms = await readHostSettings(hub, HOST_ID, 'permissions', undefined, text)
assert.equal(
  daemonPerms.fields.some((f) => f.key.startsWith('computer-use.')),
  false,
)
assert.equal(daemonPerms.fields.find((f) => f.key === 'general.strict-permissions')?.editable, true)
await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'permissions',
    { generation, key: 'computer-use.enabled', before: true, value: false },
    text,
  ),
  { code: 'operation_restricted' },
)
computerUseSupported = true

// 9. Remote section: HOST_SETTING_KEYS.remote fields are editable while
// READ_ONLY_HOST_SETTING_KEYS.remote fields remain locked.
adminCalls.length = 0
settings = {
  ...settings,
  remote: {
    ...settings.remote,
    name: null,
    allowUserForwards: false,
    allowLanForwards: false,
    inbox: { dir: null, requireConfirm: true, minFreeBytes: 512 * 1024 * 1024 },
  },
}
const remoteView = await readHostSettings(hub, HOST_ID, 'remote', undefined, text)
assert.deepEqual(
  remoteView.fields.find((f) => f.key === 'remote.host-name'),
  { key: 'remote.host-name', value: null, editable: true },
)
assert.deepEqual(
  remoteView.fields.find((f) => f.key === 'remote.user-forwards'),
  { key: 'remote.user-forwards', value: false, editable: true },
)
assert.equal(
  remoteView.fields.some((f) => f.key === 'remote.allow-lan-forwards'),
  false,
)
assert.deepEqual(
  remoteView.fields.find((f) => f.key === 'remote.inbox-confirm'),
  { key: 'remote.inbox-confirm', value: true, editable: true },
)
const minFreeField = remoteView.fields.find((f) => f.key === 'remote.inbox-min-free')
assert.equal(minFreeField?.editable, true)
assert.equal(minFreeField?.value, 512 * 1024 * 1024)
assert.deepEqual(
  minFreeField?.choices?.map((c) => c.label),
  ['256 MB', '512 MB', '1 GB', '2 GB', '5 GB'],
)

// Every READ_ONLY_HOST_SETTING_KEYS.remote field stays non-editable and rejects edits.
for (const roKey of [
  'remote.remote',
  'remote.prevent-sleep',
  'remote.discoverable',
  'remote.relay',
  'remote.direct',
]) {
  const field = remoteView.fields.find((f) => f.key === roKey)
  assert.ok(field, `expected ${roKey} in remote`)
  assert.equal(field.editable, false, `${roKey} must remain read-only`)
}
for (const [roKey, before, value] of [
  ['remote.remote', false, true],
  ['remote.prevent-sleep', 'off', 'ac'],
  ['remote.discoverable', false, true],
  ['remote.relay', true, false],
  ['remote.direct', false, true],
  ['remote.allow-lan-forwards', false, true],
]) {
  await assert.rejects(
    readHostSettings(hub, HOST_ID, 'remote', { generation, key: roKey, before, value }, text),
    { code: 'operation_restricted' },
  )
}
assert.equal(adminCalls.length, 0)

// Edit remote.host-name (set and reset to null), rejecting invalid control chars / oversize.
await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'remote',
    { generation, key: 'remote.host-name', before: null, value: 'bad\nname' },
    text,
  ),
  { code: 'invalid_request' },
)
await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'remote',
    { generation, key: 'remote.host-name', before: null, value: 'a'.repeat(65) },
    text,
  ),
  { code: 'invalid_request' },
)
const named = await readHostSettings(
  hub,
  HOST_ID,
  'remote',
  { generation, key: 'remote.host-name', before: null, value: '  Build Server  ' },
  text,
)
assert.deepEqual(
  named.fields.find((f) => f.key === 'remote.host-name'),
  { key: 'remote.host-name', value: 'Build Server', display: 'Build Server', editable: true },
)
const unnamed = await readHostSettings(
  hub,
  HOST_ID,
  'remote',
  { generation, key: 'remote.host-name', before: 'Build Server', value: '' },
  text,
)
assert.deepEqual(
  unnamed.fields.find((f) => f.key === 'remote.host-name'),
  { key: 'remote.host-name', value: null, editable: true },
)

// Enabling allowUserForwards exposes allowLanForwards as editable, and inbox settings update cleanly.
const forwardsOn = await readHostSettings(
  hub,
  HOST_ID,
  'remote',
  { generation, key: 'remote.user-forwards', before: false, value: true },
  text,
)
assert.deepEqual(
  forwardsOn.fields.find((f) => f.key === 'remote.allow-lan-forwards'),
  { key: 'remote.allow-lan-forwards', value: false, editable: true },
)
const lanOn = await readHostSettings(
  hub,
  HOST_ID,
  'remote',
  { generation, key: 'remote.allow-lan-forwards', before: false, value: true },
  text,
)
assert.equal(lanOn.fields.find((f) => f.key === 'remote.allow-lan-forwards')?.value, true)

const inboxConfirmOff = await readHostSettings(
  hub,
  HOST_ID,
  'remote',
  { generation, key: 'remote.inbox-confirm', before: true, value: false },
  text,
)
assert.equal(inboxConfirmOff.fields.find((f) => f.key === 'remote.inbox-confirm')?.value, false)

await assert.rejects(
  readHostSettings(
    hub,
    HOST_ID,
    'remote',
    { generation, key: 'remote.inbox-min-free', before: 512 * 1024 * 1024, value: 12345 },
    text,
  ),
  { code: 'invalid_request' },
)
const inboxMinFree1G = await readHostSettings(
  hub,
  HOST_ID,
  'remote',
  {
    generation,
    key: 'remote.inbox-min-free',
    before: 512 * 1024 * 1024,
    value: 1024 * 1024 * 1024,
  },
  text,
)
assert.equal(
  inboxMinFree1G.fields.find((f) => f.key === 'remote.inbox-min-free')?.value,
  1024 * 1024 * 1024,
)

// Custom non-preset inbox.minFreeBytes value is preserved in choices.
settings = {
  ...settings,
  remote: {
    ...settings.remote,
    inbox: { ...settings.remote.inbox, minFreeBytes: 768 * 1024 * 1024 },
  },
}
const customMinFree = await readHostSettings(hub, HOST_ID, 'remote', undefined, text)
assert.ok(
  customMinFree.fields
    .find((f) => f.key === 'remote.inbox-min-free')
    ?.choices?.some((c) => c.value === 768 * 1024 * 1024 && c.label === '768 MB'),
)

assert.deepEqual(adminCalls, [
  ['update', { remote: { name: 'Build Server' } }],
  ['update', { remote: { name: null } }],
  ['update', { remote: { allowUserForwards: true } }],
  ['update', { remote: { allowLanForwards: true } }],
  ['update', { remote: { inbox: { requireConfirm: false } } }],
  ['update', { remote: { inbox: { minFreeBytes: 1024 * 1024 * 1024 } } }],
])

// Legacy host omitting allowUserForwards / inbox hides those controls and refuses writes.
legacyRemoteOmitData = true
const legacyRemote = await readHostSettings(hub, HOST_ID, 'remote', undefined, text)
for (const key of [
  'remote.user-forwards',
  'remote.allow-lan-forwards',
  'remote.inbox-confirm',
  'remote.inbox-min-free',
]) {
  assert.equal(
    legacyRemote.fields.some((f) => f.key === key),
    false,
  )
  await assert.rejects(
    readHostSettings(hub, HOST_ID, 'remote', { generation, key, before: false, value: true }, text),
    { code: 'operation_restricted' },
  )
}
legacyRemoteOmitData = false

console.log('Paired host settings harness, permissions, and remote projection/edits passed.')
