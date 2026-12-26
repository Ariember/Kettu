// No actual browser, credential store, shell, or client clipboard is opened.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { runnerImport } from 'vite'

const options = {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}
const { module: signIn } = await runnerImport(
  path.join(import.meta.dirname, 'live-agent-signin.ts'),
  options,
)
const { module: clipboard } = await runnerImport(
  path.join(import.meta.dirname, 'live-account-sync.ts'),
  options,
)
const { module: google } = await runnerImport(
  path.join(import.meta.dirname, 'live-agent-google.ts'),
  options,
)
const agentId = 'trae~local'
const method = { type: 'agent', id: 'handle-privately', name: 'Account', delegated: true }
const state = {
  id: agentId,
  name: 'Local TRAE',
  registered: true,
  authMethods: [method],
}
const methodKey = signIn.signInMethods(state)[0].key
const link = { type: 'agents.signInLink', agentId, url: 'https://auth.example.com/login' }

function fixture() {
  const requested = Promise.withResolvers()
  const completed = Promise.withResolvers()
  const calls = []
  const opened = []
  const status = { ...state }
  const port = {
    async request(name, params) {
      if (name === 'agents.list') return [status]
      if (name === 'agentProviders.get') return { officialDisabled: false }
      calls.push([name, params])
      if (name === 'agents.authenticate') {
        requested.resolve()
        await completed.promise
      } else if (name === 'agents.cancelSignIn') {
        completed.reject(new Error('private cancellation reason'))
      } else {
        assert.fail('Unexpected host request')
      }
    },
  }
  const service = new signIn.AgentSignIn(port, async (url) => {
    opened.push(url)
  })
  return { service, requested, completed, calls, opened, status }
}

{
  const { service, requested, completed, calls, opened } = fixture()
  service.receive(link)
  const waiting = service.start(agentId, methodKey)
  await requested.promise
  await assert.rejects(service.start(agentId, methodKey), { code: 'operation_restricted' })
  await assert.rejects(service.cancel('trae~another'), { code: 'operation_restricted' })
  service.receive({ ...link, agentId: 'trae~another' })
  assert.deepEqual(opened, [])
  service.receive(link)
  service.receive(link)
  completed.resolve()
  await waiting
  service.receive(link)
  assert.deepEqual(opened, [link.url])
  assert.deepEqual(calls, [['agents.authenticate', { agentId, methodId: method.id }]])
}

{
  const { service, requested, calls, opened } = fixture()
  const waiting = service.start(agentId, methodKey)
  await requested.promise
  service.receive({ ...link, url: 'file:///untrusted' })
  await assert.rejects(waiting, { code: 'request_failed' })
  assert.deepEqual(opened, [])
  assert.deepEqual(calls.at(-1), ['agents.cancelSignIn', { agentId }])
}

for (const action of ['cancel', 'close']) {
  const { service, requested, calls, opened } = fixture()
  const waiting = service.start(agentId, methodKey)
  await requested.promise
  if (action === 'cancel') await service.cancel(agentId)
  else await service.close()
  await waiting
  service.receive(link)
  assert.deepEqual(opened, [])
  assert.deepEqual(calls.at(-1), ['agents.cancelSignIn', { agentId }])
}

{
  const { service, calls, status } = fixture()
  status.disabled = true
  await assert.rejects(service.start(agentId, methodKey), { code: 'agent_unavailable' })
  assert.deepEqual(calls, [])
}

{
  const terminal = { type: 'terminal', id: 'login', name: 'Login', command: 'codex login' }
  const status = { id: 'codex', name: 'Codex', authMethods: [terminal] }
  const port = {
    async request(name) {
      if (name === 'agentProviders.get') return { officialDisabled: true }
      return [status]
    },
  }
  await assert.rejects(
    signIn.resolveTerminalSignIn(port, {
      agentId: status.id,
      confirmed: true,
      key: signIn.signInMethods(status)[0].key,
    }),
    { code: 'operation_restricted' },
  )
}

{
  const writes = []
  const runner = async (spec, text) => {
    assert.equal(spec.command, 'C:\\Windows\\System32\\clip.exe')
    assert(!JSON.stringify(spec).includes(text))
    writes.push(text)
  }
  const signal = new AbortController().signal
  const config = { runner, platform: 'win32', env: { SystemRoot: 'C:\\Windows' } }
  const command = '$env:TRAE_HOME="C:\\工作目录"; traecli login --personal'
  await clipboard.copyTerminalLoginToClipboard(command, signal, config)
  await assert.rejects(clipboard.copyTerminalLoginToClipboard(command + '\nextra', signal, config))
  await assert.rejects(clipboard.copyRecoveryCodeToClipboard(command, signal, config))
  assert.deepEqual(writes, [command])
}

function googleFixture({ late = false, malicious = false } = {}) {
  const agentId = 'antigravity~work'
  const url = malicious
    ? 'https://accounts.google.com.invalid/start'
    : 'https://accounts.google.com/o/oauth2/v2/auth?state=never-forward-this'
  const status = {
    id: agentId,
    harnessId: 'antigravity',
    name: 'Work',
    registered: true,
    isolation: {
      mode: 'file',
      supported: true,
      minVersion: '1.5.16',
      sharedConfig: false,
      loginCommands: { powershell: 'agy acp --login --gemini-dir "private-folder"' },
    },
    configDir: { runs: 'private-folder' },
  }
  const approved = google.googleSignIn(status)
  assert(!JSON.stringify(approved).includes('private-folder'))
  const started = Promise.withResolvers()
  const ready = Promise.withResolvers()
  const calls = []
  const opened = []
  const copied = []
  const port = {
    async request(name, params) {
      if (name === 'agents.list') return [status]
      if (name === 'agentProviders.get') return { officialDisabled: false }
      calls.push([name, params])
      if (name === 'agents.startAgyLogin') {
        started.resolve()
        if (late) await ready.promise
        return { url }
      }
      if (name === 'agents.cancelAgyLogin') return null
      if (name === 'agents.finishAgyLogin') {
        if (params.code === 'incorrect') throw new Error('sensitive callback: ' + params.code)
        return { email: 'private-address' }
      }
      assert.fail('unexpected Google login request')
    },
  }
  const flow = 47
  const request = (op, extra = {}) => ({ action: 'agentGoogleLogin', agentId, op, flow, ...extra })
  const login = new google.GoogleAgentLogin(
    port,
    async (link) => opened.push(link),
    async (link) => copied.push(link),
  )
  const start = () => login.handle(request('start', { key: approved.key, confirmed: true }))
  return {
    agentId,
    url,
    status,
    port,
    start,
    login,
    request,
    opened,
    copied,
    calls,
    started,
    ready,
  }
}

{
  const { agentId, url, status, port, start, login, request, opened, copied, calls } =
    googleFixture()
  assert.deepEqual(await start(), { origin: 'https://accounts.google.com' })
  assert.deepEqual(opened, [])
  await assert.rejects(login.handle(request('open', { flow: 46 })), {
    code: 'operation_restricted',
  })
  await assert.rejects(login.handle(request('open', { url })), { code: 'invalid_request' })
  await login.handle(request('open'))
  await login.handle(request('copy'))
  assert.deepEqual(opened, [url])
  assert.deepEqual(copied, [url])
  const key = signIn.googleSignIn(status).fallback.powershell
  assert.equal(
    await signIn.resolveTerminalSignIn(port, { agentId, key, confirmed: true }),
    status.isolation.loginCommands.powershell,
  )
  for (const code of ['line\nbreak', 'a'.repeat(8193), '']) {
    await assert.rejects(login.handle(request('finish', { code })), { code: 'invalid_request' })
  }
  await assert.rejects(
    login.handle(request('finish', { code: 'incorrect' })),
    (error) => error.code === 'request_failed' && !String(error).includes('incorrect'),
  )
  assert.equal(await login.handle(request('finish', { code: '  local-code  ' })), null)
  assert.deepEqual(calls.at(-1), ['agents.finishAgyLogin', { agentId, code: 'local-code' }])
  await assert.rejects(login.handle(request('copy')), { code: 'operation_restricted' })
  status.isolation.supported = false
  assert.equal(google.googleSignIn(status).key, null)
  await assert.rejects(start(), { code: 'operation_restricted' })
  await assert.rejects(signIn.resolveTerminalSignIn(port, { agentId, key, confirmed: true }), {
    code: 'operation_restricted',
  })
}

{
  const { start, opened, calls } = googleFixture({ malicious: true })
  await assert.rejects(start(), { code: 'operation_restricted' })
  assert.deepEqual(opened, [])
  assert.equal(calls.at(-1)[0], 'agents.cancelAgyLogin')
}

{
  const { start, login, started, ready, calls } = googleFixture({ late: true })
  const waiting = start()
  await started.promise
  const stopping = login.close()
  ready.resolve()
  await stopping
  await assert.rejects(waiting, { code: 'operation_restricted' })
  assert.deepEqual(
    calls.map(([name]) => name),
    ['agents.startAgyLogin', 'agents.cancelAgyLogin', 'agents.cancelAgyLogin'],
  )
}

// Regression: clearAgentCredentials postClearAction branches (authenticate, terminal, choose).
{
  const makeClearPort = (authMethods) => {
    let expired = true
    const status = () => ({
      id: 'claude-code',
      harnessId: 'claude-code',
      name: 'Claude Code',
      registered: true,
      signIn: 'signed-in',
      canClearCredentials: true,
      credentialExpired: expired,
      authMethods,
    })
    return {
      async request(name) {
        if (name === 'agents.list') return [status()]
        if (name === 'agents.clearCredentials') {
          expired = false
          return
        }
        assert.fail(`unexpected clearCredentials host call: ${name}`)
      },
    }
  }

  const authRes = await signIn.clearAgentCredentials(
    makeClearPort([{ type: 'agent', id: 'oauth', name: 'Sign in' }]),
    'claude-code',
  )
  assert.equal(authRes.postClearAction.kind, 'authenticate')
  assert.match(authRes.postClearAction.key, /^[0-9a-f]{64}$/)

  const termRes = await signIn.clearAgentCredentials(
    makeClearPort([{ type: 'terminal', id: 'cli', name: 'CLI', command: 'claude login' }]),
    'claude-code',
  )
  assert.equal(termRes.postClearAction.kind, 'terminal')
  assert.match(termRes.postClearAction.key, /^[0-9a-f]{64}$/)

  const chooseRes = await signIn.clearAgentCredentials(
    makeClearPort([
      { type: 'agent', id: 'oauth', name: 'OAuth' },
      { type: 'terminal', id: 'cli', name: 'CLI', command: 'claude login' },
    ]),
    'claude-code',
  )
  assert.deepEqual(chooseRes.postClearAction, { kind: 'choose', key: null })
}

// Regression: provider terminal login keys resolve through both resolveProviderTerminalSignIn
// and unified resolveTerminalSignIn (for live-terminal.ts & agentCopySignIn).
{
  const provider = {
    id: 'openai',
    name: 'OpenAI',
    methods: [{ type: 'oauth', label: 'OAuth' }],
    accounts: [],
    loginCommand: 'pi auth login openai',
  }
  const status = {
    id: 'pi',
    harnessId: 'pi',
    name: 'Pi',
    registered: true,
    providers: [provider],
    authMethods: [{ type: 'terminal', id: 'main', name: 'Main', command: 'pi login' }],
  }
  const port = {
    async request(name) {
      if (name === 'agents.list') return [status]
      if (name === 'agentProviders.get') return { officialDisabled: true }
      assert.fail(`unexpected provider terminal call: ${name}`)
    },
  }
  const pKey = signIn.providerTerminalKey(status, provider)
  assert.match(pKey, /^[0-9a-f]{64}$/)
  assert.equal(
    await signIn.resolveProviderTerminalSignIn(port, {
      agentId: 'pi',
      providerId: 'openai',
      key: pKey,
      confirmed: true,
    }),
    'pi auth login openai',
  )
  assert.equal(
    await signIn.resolveTerminalSignIn(port, {
      agentId: 'pi',
      key: pKey,
      confirmed: true,
    }),
    'pi auth login openai',
  )
  // Regular harness terminal login remains blocked when officialDisabled is true.
  const mainKey = signIn.signInMethods(status)[0].key
  await assert.rejects(
    signIn.resolveTerminalSignIn(port, {
      agentId: 'pi',
      key: mainKey,
      confirmed: true,
    }),
    { code: 'operation_restricted' },
  )
}

console.log('Agent sign-in, isolation, cancellation, browser handoff and clipboard checks passed.')
