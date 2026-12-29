// Exercise the real PKCE listener with a synthetic browser and account API only.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { mkdir, mkdtemp, readFile, readdir, rm, stat, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { setImmediate } from 'node:timers/promises'
import { URL } from 'node:url'

const { AbortSignal, Response, fetch } = globalThis
const restricted = { name: 'PreviewError', code: 'operation_restricted' }
const hidden = 'private-fixture-value'
const agent = {
  id: 'codex',
  name: 'Codex',
  state: 'available',
  signIn: 'unknown',
  account: { email: hidden },
  binaryPath: hidden,
  detail: hidden,
}

function verifyPublic(frame) {
  const serialized = JSON.stringify(frame)
  assert.ok(!serialized.includes(hidden))
  assert.ok(
    !/redirect_uri|code_challenge|code_verifier|refresh_token|access_token|avatarUrl|https?:/i.test(
      serialized,
    ),
  )
  return frame
}

export async function verifyLiveAccount(AccountService, LiveConfigSync) {
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-account-test-'))
  const profile = path.join(root, 'Kettu GPUI Dev')
  const remote = path.join(profile, 'remote')
  const file = path.join(remote, 'account.json')
  const frames = []
  const calls = []
  const opened = []
  const requests = []
  const instances = []
  let submitGate
  let malformedReport = false
  const avatarPath =
    '/api/v1/avatars/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.png'
  const avatarBody =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
  const avatarRequests = []
  let avatarUrl = hidden
  let cloud = false
  let locale = 'zh-CN'
  let statuses = [agent, { ...agent, id: 'fake-agent' }, { ...agent, id: 'pi', hidden: true }]
  let blocked = false
  let failBrowser = false
  let offline = false
  let browserGate
  let exchangeGate
  let botTokenGate
  let tokenErrorMode = null
  let saving
  let token = 0
  let challenge
  let relayMode = 'ok'
  let relayGate
  let relayTokenSeq = 0
  const relayTokenCanary = 'relay-short-token-canary-'
  const ctx = {
    profile,
    locale: () => locale,
    cloud: () => cloud,
    emit(id, data) {
      assert.equal(id, 0)
      const verified = verifyPublic(data)
      assert.ok(!JSON.stringify(verified).includes(relayTokenCanary))
      frames.push(verified)
      if (data.account.state === 'saving') saving?.resolve()
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (blocked) throw new Error(hidden)
        return statuses
      },
    },
  }
  class Fixture extends AccountService {
    async openBrowser(url) {
      if (failBrowser) throw new Error(hidden)
      opened.push(new URL(url))
      if (browserGate) {
        browserGate.entered.resolve()
        await browserGate.resume.promise
      }
    }

    async request(url, init) {
      const pathname = new URL(url).pathname
      requests.push(pathname)
      if (offline) throw new Error(hidden)
      if (pathname === '/api/v1/reports') {
        assert.equal(init.method, 'POST')
        assert.equal(init.redirect, 'error')
        assert.ok(init.headers.authorization === 'Bearer ' + hidden + '-access')
        assert.equal(init.body.get('description'), 'Example report')
        assert.deepEqual(
          Array.from(new Uint8Array(await init.body.get('bundle').arrayBuffer())),
          [80, 75, 3, 4],
        )
        if (submitGate) {
          submitGate.entered.resolve()
          await submitGate.resume.promise
        }
        return Response.json({ id: malformedReport ? hidden : 'KR-7F3K2Q', private: hidden })
      }
      if (pathname === '/api/oauth/token') {
        if (exchangeGate) {
          exchangeGate.entered.resolve()
          await exchangeGate.resume.promise
          throw new Error(hidden)
        }
        if (botTokenGate) {
          const gate = botTokenGate
          botTokenGate = undefined
          gate.entered.resolve()
          await gate.resume.promise
        }
        if (tokenErrorMode === 'rate_limited') {
          return Response.json({ error: 'rate_limited' }, { status: 429 })
        }
        const form = init.body
        if (form.get('grant_type') === 'authorization_code') {
          challenge = createHash('sha256').update(form.get('code_verifier')).digest('base64url')
        } else if (form.get('refresh_token') !== hidden + '-refresh') {
          throw new Error('Unexpected refresh')
        }
        return Response.json({
          access_token: hidden + '-access',
          refresh_token: hidden + '-refresh',
          expires_in: 3600,
        })
      }
      if (pathname === avatarPath) {
        avatarRequests.push(init)
        return new Response(globalThis.Buffer.from(avatarBody, 'base64'), {
          headers: { 'content-type': 'image/png' },
        })
      }
      if (pathname === '/api/v1/me') {
        return Response.json({
          account: { id: hidden, email: 'dev@example.test', name: 'Dev', avatarUrl },
          subscription: { status: 'active' },
          plan: { id: hidden, name: 'Team', maxDevices: 4, storageBytes: 4096 },
          usage: { devices: 1, storageBytes: 0 },
          points: { balance: 0 },
        })
      }
      if (pathname === '/api/v1/relay/token') {
        if (relayGate) {
          const gate = relayGate
          relayGate = undefined
          gate.entered.resolve()
          await gate.resume.promise
        }
        if (relayMode === 'community-only') {
          return Response.json({
            token: `${relayTokenCanary}${++relayTokenSeq}`,
            expiresAt: Date.now() + 3600_000,
            relayGroups: ['community'],
          })
        }
        if (relayMode === 'expired') {
          return Response.json({
            token: `${relayTokenCanary}${++relayTokenSeq}`,
            expiresAt: Date.now() - 1000,
            relayGroups: ['official'],
          })
        }
        if (relayMode === 'unsupported') {
          return Response.json({ error: 'not_found', message: hidden }, { status: 404 })
        }
        if (relayMode === 'unauthorized') {
          return Response.json({ error: 'unauthorized', message: hidden }, { status: 401 })
        }
        return Response.json({
          token: `${relayTokenCanary}${++relayTokenSeq}`,
          expiresAt: Date.now() + 3600_000,
          relayGroups: ['official'],
        })
      }
      if (pathname === '/api/oauth/revoke') return new Response(null)
      throw new Error('Unexpected account call')
    }
  }
  const accountUpdates = []
  const hostRuntime = {
    settings: { snapshot: () => ({}) },
    agentsReady: async () => {},
    onHostAccount: (id, market) => accountUpdates.push({ id, market }),
  }
  const start = (runtime) => {
    const service = new Fixture(ctx, runtime)
    instances.push(service)
    return service
  }
  let service = start(hostRuntime)
  const send = async (action) => verifyPublic(await service.handle(3, ++token, { action }))
  const callback = (url, state = url.searchParams.get('state')) => {
    const redirect = new URL(url.searchParams.get('redirect_uri'))
    assert.equal(redirect.hostname, '127.0.0.1')
    assert.equal(redirect.pathname, '/callback')
    redirect.searchParams.set('code', 'fixture')
    redirect.searchParams.set('state', state)
    return fetch(redirect, { redirect: 'manual', signal: AbortSignal.timeout(15_000) })
  }
  try {
    await mkdir(profile)
    for (const data of [
      null,
      [],
      {},
      { action: 'signIn' },
      { action: 'agents.logout' },
      { action: 'sharingAccess' },
      { action: 'reportAccess' },
      { action: 'botAccountToken' },
      { action: 'submitReport', bundle: hidden },
      { action: 'withToken' },
      { action: 'profile', profile: hidden },
      { action: 'status', profile: hidden },
      { action: 'sign-in', url: hidden },
      { action: 'sign-out', token: hidden },
      { action: 'manage', url: hidden },
      { action: 'points', url: hidden },
      { action: 'devices', accountId: hidden },
      { action: 'refresh', params: null },
      Object.create({ action: 'sign-in' }),
    ]) {
      await assert.rejects(service.handle(1, ++token, data), {
        name: 'PreviewError',
        code: 'invalid_request',
        message: 'invalid_request',
      })
    }
    assert.equal(calls.length, 0)
    const profileStatus = await send('profile')
    assert.equal(profileStatus.account.state, 'signed-out')
    assert.equal(profileStatus.agents, null)
    assert.equal(calls.length, 0, 'Opening the workbench must not wait for agents.list')
    const first = await send('status')
    assert.ok(first.revision > profileStatus.revision)
    assert.equal(first.account.state, 'signed-out')
    assert.deepEqual(first.agents, [{ id: 'codex', name: 'Codex', state: 'unchecked' }])
    assert.equal(first.cloud, false)
    assert.equal(await service.reportAccess(), null)
    const unavailableSharing = await service.sharingAccess()
    assert.equal(unavailableSharing.account(), null)
    await assert.rejects(
      unavailableSharing.withToken(async () => assert.fail('signed-out callback')),
      {
        name: 'NotSignedIn',
      },
    )
    await assert.rejects(send('sign-in'), restricted)
    await assert.rejects(send('sign-out'), restricted)
    await assert.rejects(send('manage'), restricted)
    await assert.rejects(send('points'), restricted)
    await assert.rejects(send('devices'), restricted)
    assert.deepEqual(await readdir(profile), [])
    assert.equal(opened.length, 0)
    assert.equal(requests.length, 0)

    blocked = true
    assert.equal((await send('status')).agents, null)
    blocked = false
    statuses = []
    assert.deepEqual((await send('status')).agents, [])
    statuses = [{ ...agent, credentialExpired: true }]
    service.receive({ type: 'agent.status', status: statuses[0] })
    await setImmediate()
    assert.equal(frames.at(-1).agents[0].state, 'auth_required')
    const changedCount = frames.length
    service.receive({ type: 'agent.status', status: statuses[0] })
    await setImmediate()
    assert.equal(frames.length, changedCount)
    assert.ok(calls.every(([method, params]) => method === 'agents.list' && params === undefined))

    cloud = true
    failBrowser = true
    assert.equal((await send('sign-in')).account.failure, 'local')
    failBrowser = false
    await assert.rejects(send('devices'), restricted)
    await send('sign-in')
    const full = opened.at(-1)
    const denied = new URL(full.searchParams.get('redirect_uri'))
    denied.searchParams.set('error', 'device_limit')
    denied.searchParams.set('state', full.searchParams.get('state'))
    const redirect = await fetch(denied, {
      redirect: 'manual',
      signal: AbortSignal.timeout(15_000),
    })
    assert.equal(redirect.status, 302)
    assert.equal((await send('status')).account.manageDevices, true)
    await send('devices')
    assert.equal(opened.at(-1).pathname, '/zh-CN/account/devices/')
    browserGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    const opening = send('sign-in')
    await browserGate.entered.promise
    await assert.rejects(send('sign-in'), { code: 'session_busy' })
    assert.equal((await send('cancel')).account.state, 'signed-out')
    browserGate.resume.resolve()
    assert.equal((await opening).account.state, 'signed-out')
    browserGate = undefined
    assert.equal(requests.length, 0)
    assert.equal((await send('sign-in')).account.state, 'signing-in')
    cloud = false
    assert.equal((await callback(opened.at(-1))).status, 410)
    assert.equal(requests.length, 0)
    assert.equal((await send('status')).account.state, 'signed-out')
    cloud = true

    // An error from a cancelled exchange must not close a newer browser listener.
    exchangeGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    await send('sign-in')
    const previous = callback(opened.at(-1))
    await exchangeGate.entered.promise
    assert.equal((await send('cancel')).account.state, 'signed-out')
    assert.equal((await previous).status, 410)
    assert.equal((await send('sign-in')).account.state, 'signing-in')
    exchangeGate.resume.resolve()
    exchangeGate = undefined
    await setImmediate()
    assert.equal((await send('status')).account.state, 'signing-in')
    requests.length = 0
    await assert.rejects(send('sign-in'), restricted)
    const login = opened.at(-1)
    assert.equal(login.pathname, '/zh-CN/signin/app/')
    assert.equal(login.searchParams.get('code_challenge_method'), 'S256')
    assert.ok(login.searchParams.get('state'))
    assert.ok(!login.searchParams.has('code_verifier'))
    assert.equal((await callback(login, 'wrong')).status, 400)
    assert.equal(requests.length, 0)
    saving = Promise.withResolvers()
    const completing = callback(login)
    await saving.promise
    assert.equal((await send('cancel')).account.state, 'saving')
    assert.equal((await completing).status, 302)
    assert.ok(challenge === login.searchParams.get('code_challenge'))
    const signedIn = frames.at(-1).account
    assert.equal(signedIn.state, 'signed-in')
    assert.equal(signedIn.name, 'Dev')
    assert.deepEqual(accountUpdates.at(-1), {
      id: hidden,
      market: { name: 'Dev', email: 'dev@example.test' },
    })
    assert.equal(signedIn.plan, 'Team')
    assert.equal(signedIn.points, 0)
    assert.equal(signedIn.storageBytes, 0)
    const stored = JSON.parse(await readFile(file, 'utf8'))
    assert.ok(!JSON.stringify(stored).includes(hidden + '-access'))
    if (process.platform === 'win32') {
      assert.equal(stored.encrypted, true)
      assert.ok(!stored.token.includes(hidden))
    } else {
      assert.equal((await stat(file)).mode & 0o777, 0o600)
      assert.equal((await stat(remote)).mode & 0o777, 0o700)
    }
    locale = 'en'
    await send('manage')
    assert.equal(opened.at(-1).pathname, '/account/')
    await send('points')
    assert.equal(opened.at(-1).pathname, '/account/points/')
    await assert.rejects(send('devices'), restricted)
    await service.close()
    await assert.rejects(send('status'), restricted)
    await assert.rejects(send('profile'), restricted)
    service = start(hostRuntime)
    cloud = false
    requests.length = 0
    const callsBeforeRestore = calls.length
    const restoredProfile = await send('profile')
    assert.equal(restoredProfile.account.state, 'signed-in')
    assert.equal(restoredProfile.account.name, 'Dev')
    assert.equal(calls.length, callsBeforeRestore)
    assert.equal((await send('status')).account.name, 'Dev')
    await assert.rejects(send('refresh'), restricted)
    assert.equal(requests.length, 0)
    cloud = true
    assert.equal((await send('refresh')).account.plan, 'Team')
    assert.deepEqual(requests, ['/api/oauth/token', '/api/v1/me'])
    offline = true
    const stale = await send('refresh')
    assert.equal(stale.account.state, 'signed-in')
    assert.equal(stale.problem, 'refresh')
    offline = false
    assert.equal((await send('refresh')).problem, undefined)
    avatarUrl = avatarPath
    await send('refresh')
    await setImmediate()
    const pictured = await send('status')
    assert.equal(pictured.account.avatar, `data:image/png;base64,${avatarBody}`)
    assert.ok(!JSON.stringify(pictured).includes(avatarPath))
    assert.equal(avatarRequests.length, 1)
    assert.equal(avatarRequests[0].headers, undefined)
    assert.equal(avatarRequests[0].credentials, 'omit')
    assert.equal(avatarRequests[0].redirect, 'manual')
    cloud = false
    assert.equal((await send('status')).account.avatar, undefined)
    cloud = true
    avatarUrl = `https://avatars.githubusercontent.com/u/1?token=${hidden}`
    const countBefore = requests.length
    assert.equal((await send('refresh')).account.avatar, undefined)
    assert.ok(requests.slice(countBefore).every((path) => path.startsWith('/api/')))
    avatarUrl = hidden
    offline = true
    const out = await send('sign-out')
    assert.equal(out.account.state, 'signed-out')
    assert.deepEqual(accountUpdates.at(-1), { id: null, market: null })
    assert.equal(out.problem, 'revoke')
    assert.equal(requests.at(-1), '/api/oauth/revoke')
    await assert.rejects(stat(file), { code: 'ENOENT' })
    assert.equal((await send('sign-in')).account.state, 'signing-in')
    offline = false
    saving = Promise.withResolvers()
    const last = callback(opened.at(-1))
    await saving.promise
    const count = frames.length
    await service.close()
    assert.equal((await last).status, 302)
    assert.equal(JSON.parse(await readFile(file, 'utf8')).profile.name, 'Dev')
    assert.equal(frames.length, count)

    // Cloud-off sign-out is local only. Closing an open listener must not sign in.
    service = start()
    cloud = false
    requests.length = 0
    await send('status')
    assert.equal((await send('sign-out')).problem, 'revoke')
    assert.equal(requests.length, 0)
    cloud = true
    await send('sign-in')
    const waitingCount = frames.length
    await service.close()
    assert.equal(frames.length, waitingCount)
    await assert.rejects(stat(file), { code: 'ENOENT' })

    // A malformed record is an error. A read-only status must not quarantine it.
    service = start()
    await writeFile(file, '{')
    assert.equal((await send('profile')).account.state, 'unavailable')
    assert.equal((await send('status')).account.state, 'unavailable')
    await assert.rejects(() => service.relayGrant(), { code: 'request_failed' })
    assert.equal(await readFile(file, 'utf8'), '{')
    await rm(file)
    assert.equal((await send('status')).account.state, 'signed-out')
    await service.close()

    // RelayAccount contract: lazy on-demand relayGrant(), no login/fallback, strict invalidation.
    service = start()
    cloud = false
    requests.length = 0
    opened.length = 0
    assert.equal(service.relayAccountId(), null)
    await assert.rejects(() => service.relayGrant(), restricted)
    assert.equal(requests.length, 0)
    assert.equal(opened.length, 0)

    // Signed out with cloud enabled: rejects auth_required without opening login or hitting network.
    cloud = true
    await assert.rejects(() => service.relayGrant(), {
      name: 'PreviewError',
      code: 'auth_required',
    })
    assert.equal(service.relayAccountId(), null)
    assert.equal(requests.length, 0)
    assert.equal(opened.length, 0)
    await service.close()

    // Persisted signed-in account: lazy hydration on first relayGrant() without spurious change event.
    await mkdir(remote, { recursive: true })
    await writeFile(
      file,
      JSON.stringify({
        version: 1,
        profile: { id: hidden, email: 'dev@example.test', name: 'Dev', avatarUrl: null },
        subscription: 'active',
        token: hidden + '-refresh',
        encrypted: false,
        plainText: true,
      }),
      'utf8',
    )
    service = start()
    cloud = true
    requests.length = 0
    let relayChanges = 0
    const unsubRelay = service.onRelayAccountChange(() => {
      relayChanges++
    })
    // Before explicit relayGrant(), no disk or network I/O occurred.
    assert.equal(service.relayAccountId(), null)
    assert.equal(requests.length, 0)

    const grant = await service.relayGrant()
    assert.equal(grant.account, hidden)
    assert.ok(grant.token.startsWith(relayTokenCanary))
    assert.notEqual(grant.token, hidden + '-access')
    assert.notEqual(grant.token, hidden + '-refresh')
    assert.ok(grant.expiresAt > Date.now())
    assert.equal(service.relayAccountId(), hidden)
    assert.equal(relayChanges, 0, 'lazy initial hydration must not fire spurious change event')
    assert.deepEqual(requests, ['/api/oauth/token', '/api/v1/relay/token'])

    // Sharing lives inside the host. Only its callbacks see tokens. Signed-out, closed and
    // cloud-disabled account handles must not retain access to an earlier identity.
    const sharing = await service.sharingAccess()
    assert.equal(new URL(sharing.base).protocol, 'https:')
    assert.deepEqual(sharing.account(), { id: hidden, email: 'dev@example.test' })
    const beforeSharing = frames.length
    const submit = await service.reportAccess()
    const upload = {
      description: 'Example report',
      version: '0',
      platform: 'test',
      bundle: new Uint8Array([80, 75, 3, 4]),
    }
    assert.deepEqual(verifyPublic(await submit(upload)), { ok: true, id: 'KR-7F3K2Q' })
    malformedReport = true
    assert.equal(verifyPublic(await submit(upload)).ok, false)
    malformedReport = false
    submitGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    const inflightReport = submit(upload)
    await submitGate.entered.promise
    assert.equal(await sharing.withToken(async (token) => token === hidden + '-access'), true)
    assert.equal(frames.length, beforeSharing)
    const gate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    const inflightSharing = sharing.withToken(async () => {
      gate.entered.resolve()
      await gate.resume.promise
      return 'stale'
    })
    await gate.entered.promise

    // Cloud off hides relayAccountId immediately and rejects relayGrant without network.
    cloud = false
    requests.length = 0
    gate.resume.resolve()
    submitGate.resume.resolve()
    assert.deepEqual(await inflightReport, { ok: false, reason: 'signed_out' })
    assert.deepEqual(await submit(upload), { ok: false, reason: 'signed_out' })
    submitGate = undefined
    await assert.rejects(inflightSharing, { name: 'NotSignedIn' })
    assert.equal(sharing.account(), null)
    await assert.rejects(
      sharing.withToken(async () => assert.fail('disabled callback')),
      {
        name: 'NotSignedIn',
      },
    )
    assert.equal(service.relayAccountId(), null)
    await assert.rejects(() => service.relayGrant(), restricted)
    assert.deepEqual(await service.botAccountToken(), { signedIn: false, accessToken: null })
    assert.equal(requests.length, 0)
    cloud = true

    // Host-only botAccountToken(): returns live token while signed in with cloud on, never emits.
    const framesBeforeBotToken = frames.length
    assert.deepEqual(await service.botAccountToken(), {
      signedIn: true,
      accessToken: hidden + '-access',
    })
    assert.equal(frames.length, framesBeforeBotToken)

    // Mid-flight cloud disable during botAccountToken() refresh discards a late valid token.
    const freshBotSvc = start()
    cloud = true
    const inflightBotGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    botTokenGate = inflightBotGate
    const inflightBotToken = freshBotSvc.botAccountToken()
    await inflightBotGate.entered.promise
    cloud = false
    inflightBotGate.resume.resolve()
    assert.deepEqual(await inflightBotToken, { signedIn: false, accessToken: null })
    await freshBotSvc.close()

    // Non-revoked refresh failure keeps signedIn: true with accessToken: null (matches upstream).
    const failedBotSvc = start()
    cloud = true
    tokenErrorMode = 'rate_limited'
    assert.deepEqual(await failedBotSvc.botAccountToken(), { signedIn: true, accessToken: null })
    tokenErrorMode = null
    await failedBotSvc.close()
    cloud = true

    // Free accounts can use the sponsored pool without being granted premium access.
    relayMode = 'community-only'
    const community = await service.relayGrant()
    assert.deepEqual(community.groups, ['community'])
    assert.ok(community.token.startsWith(relayTokenCanary))
    assert.equal(community.account, hidden)
    relayMode = 'expired'
    await assert.rejects(() => service.relayGrant(), {
      name: 'PreviewError',
      code: 'request_failed',
    })
    relayMode = 'unsupported'
    await assert.rejects(() => service.relayGrant(), {
      name: 'PreviewError',
      code: 'unsupported_op',
    })
    relayMode = 'unauthorized'
    await assert.rejects(() => service.relayGrant(), {
      name: 'PreviewError',
      code: 'auth_required',
    })
    relayMode = 'ok'

    // Cloud disabled while relayGrant() is in flight rejects instead of returning a late token.
    const inflightGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    relayGate = inflightGate
    const inflightGrant = service.relayGrant()
    await inflightGate.entered.promise
    cloud = false
    inflightGate.resume.resolve()
    await assert.rejects(() => inflightGrant, restricted)
    cloud = true

    // Sign-out notifies onRelayAccountChange and clears relayAccountId.
    await send('sign-out')
    assert.ok(relayChanges >= 1)
    assert.equal(sharing.account(), null)
    await assert.rejects(
      sharing.withToken(async () => assert.fail('signed-out callback')),
      {
        name: 'NotSignedIn',
      },
    )
    assert.equal(service.relayAccountId(), null)
    assert.deepEqual(await service.botAccountToken(), { signedIn: false, accessToken: null })
    await assert.rejects(() => service.relayGrant(), {
      name: 'PreviewError',
      code: 'auth_required',
    })

    // Unsubscribe stops notifications; close() notifies active listeners and blocks further grants.
    const beforeUnsub = relayChanges
    unsubRelay()
    let closeChanges = 0
    service.onRelayAccountChange(() => {
      closeChanges++
    })
    await service.close()
    assert.equal(relayChanges, beforeUnsub)
    assert.equal(closeChanges, 1)
    assert.equal(service.relayAccountId(), null)
    await assert.rejects(() => service.relayGrant(), restricted)
    assert.deepEqual(await service.botAccountToken(), { signedIn: false, accessToken: null })

    const redirected = path.join(root, 'redirected')
    await mkdir(redirected)
    await symlink(
      remote,
      path.join(redirected, 'remote'),
      process.platform === 'win32' ? 'junction' : 'dir',
    )
    ctx.profile = redirected
    service = start()
    assert.equal((await send('status')).account.state, 'unavailable')
    await assert.rejects(send('sign-in'), restricted)
    await assert.rejects(() => service.relayGrant(), restricted)
    assert.deepEqual(await service.botAccountToken(), { signedIn: false, accessToken: null })
    await service.close()

    // Config sync routing, deps creation, official backend isolation, and lifecycle invalidation.
    ctx.profile = profile
    const syncRecoveryCanary = 'KTSK-1234-5678-ABCD-EFGH-JKMN-PQRS-TVWX'
    const cloudDisableListeners = new Set()
    const appliedPatches = []
    let readyCalls = 0
    const mockRuntime = {
      settings: {
        snapshot: () => ({ appearance: { theme: 'dark' } }),
        applyExternalPatch: async (patch) => {
          appliedPatches.push(patch)
          return { applied: true }
        },
        onCloudDisable(listener) {
          cloudDisableListeners.add(listener)
          return () => cloudDisableListeners.delete(listener)
        },
      },
      agentsReady: async () => {
        readyCalls += 1
      },
    }

    let syncHttpMode = 'ok'
    let syncRequestGate
    const syncHttpCalls = []
    const clipboardCopies = []
    let clipboardGate
    let syncInvalidations = 0
    let syncCloses = 0
    let syncRevision = 0
    let capturedDeps
    let activeSyncBackend
    let currentAccountId = 'acct-alpha'

    class SyncFixture extends Fixture {
      async request(url, init) {
        const parsed = new URL(url)
        if (parsed.pathname === '/api/v1/me') {
          requests.push(parsed.pathname)
          return Response.json({
            account: {
              id: currentAccountId,
              email: 'dev@example.test',
              name: 'Dev',
              avatarUrl: hidden,
            },
            subscription: { status: 'active' },
            plan: { id: hidden, name: 'Team', maxDevices: 4, storageBytes: 4096 },
            usage: { devices: 1, storageBytes: 0 },
            points: { balance: 0 },
          })
        }
        if (parsed.pathname.startsWith('/api/v1/sync/')) {
          syncHttpCalls.push({
            url,
            method: init.method,
            redirect: init.redirect,
            auth: new globalThis.Headers(init.headers).get('authorization'),
            deviceId: new globalThis.Headers(init.headers).get('x-sync-device-id'),
          })
          if (syncRequestGate) {
            const gate = syncRequestGate
            syncRequestGate = undefined
            gate.entered.resolve()
            return await new Promise((resolveGate, rejectGate) => {
              init.signal?.addEventListener('abort', () => rejectGate(new Error('aborted')), {
                once: true,
              })
              gate.resume.promise.then(() =>
                resolveGate(
                  Response.json({
                    enabled: true,
                    vaultGeneration: 1,
                    cursor: 0,
                    usedBytes: 0,
                    quotaBytes: 4096,
                    itemCount: 0,
                  }),
                ),
              )
            })
          }
          if (syncHttpMode === 'redirect') {
            return new Response(null, {
              status: 302,
              headers: { location: 'https://evil.example/steal' },
            })
          }
          if (init.method === 'PUT') {
            return Response.json({
              etag: 'etag-1',
              revision: 1,
              updatedAt: 1700000001000,
              vaultGeneration: 1,
              usedBytes: 64,
            })
          }
          return Response.json({
            enabled: true,
            vaultGeneration: 1,
            cursor: 0,
            usedBytes: 0,
            quotaBytes: 4096,
            itemCount: 0,
          })
        }
        return super.request(url, init)
      }

      async copyRecoveryCode(code, signal) {
        clipboardCopies.push({ code, aborted: signal.aborted })
        if (clipboardGate) {
          const gate = clipboardGate
          clipboardGate = undefined
          gate.entered.resolve()
          await new Promise((resolveClip, rejectClip) => {
            signal.addEventListener(
              'abort',
              () => {
                const err = new Error('aborted')
                err.name = 'AbortError'
                rejectClip(err)
              },
              { once: true },
            )
            gate.resume.promise.then(resolveClip)
          })
        }
      }

      async createSync(deps) {
        capturedDeps = deps
        return {
          async compare(req) {
            return {
              action: 'syncCompare',
              revision: req.revision,
              recoveryCode: syncRecoveryCanary,
              items: [
                {
                  ...req.entries[0],
                  detectedAt: 11,
                  accountId: hidden,
                  fields: hidden,
                  local: { text: 'Example', truncated: false, token: hidden },
                  remote: null,
                },
              ],
            }
          },
          async handle(data) {
            if (data.action === 'syncStatus') {
              const cloudOn = deps.cloud()
              const acct = deps.accountId()
              return {
                action: 'sync',
                revision: ++syncRevision,
                state: !cloudOn ? 'cloud-off' : !acct ? 'signed-out' : 'ready',
                hasKey: Boolean(cloudOn && acct),
                // Canary fields must be stripped by AccountService's wire projection.
                accountId: acct ?? hidden,
                recoveryCode: syncRecoveryCanary,
              }
            }
            if (data.action === 'syncCreate' || data.action === 'syncNow') {
              await deps.ready()
              const acct = deps.accountId()
              const devId = await deps.deviceId()
              const backend = deps.backend(devId, acct, new globalThis.AbortController().signal)
              activeSyncBackend = backend
              const remoteStatus = await backend.status()
              if (data.action === 'syncNow') {
                await backend.put({
                  domain: 'settings',
                  itemId: 'preferences',
                  schemaVersion: 1,
                  vaultGeneration: remoteStatus.vaultGeneration,
                  ciphertext: new Uint8Array([1, 2, 3, 4]),
                })
                await deps.settings.applyExternalPatch({ appearance: { theme: 'light' } })
              }
              return {
                action: 'sync',
                revision: ++syncRevision,
                state: 'ready',
                hasKey: true,
                pushed: remoteStatus.itemCount ?? 0,
              }
            }
            if (data.action === 'syncCopy') {
              await deps.copyRecoveryCode(
                syncRecoveryCanary,
                new globalThis.AbortController().signal,
              )
              return {
                action: 'sync',
                revision: ++syncRevision,
                state: 'ready',
                hasKey: true,
                copied: true,
                recoveryCode: syncRecoveryCanary,
              }
            }
            if (data.action === 'syncRestore') {
              return {
                action: 'sync',
                revision: ++syncRevision,
                state: 'ready',
                hasKey: true,
              }
            }
            throw new Error('unexpected sync action')
          },
          invalidate() {
            syncInvalidations += 1
          },
          async close() {
            syncCloses += 1
          },
        }
      }
    }

    // Without runtime, invalid sync payloads fail with invalid_request; valid ones fail operation_restricted.
    service = start()
    await assert.rejects(service.handle(1, ++token, { action: 'syncCreate' }), {
      name: 'PreviewError',
      code: 'invalid_request',
    })
    await assert.rejects(service.handle(1, ++token, { action: 'syncStatus' }), restricted)
    await service.close()

    // With runtime on empty signed-out profile: syncStatus is strictly local and read-only.
    await rm(remote, { recursive: true, force: true })
    cloud = true
    requests.length = 0
    syncHttpCalls.length = 0
    calls.length = 0
    service = new SyncFixture(ctx, mockRuntime)
    instances.push(service)
    const emptySync = verifyPublic(await service.handle(3, ++token, { action: 'syncStatus' }))
    assert.equal(emptySync.action, 'sync')
    assert.equal(emptySync.state, 'signed-out')
    assert.equal(emptySync.hasKey, false)
    assert.ok(!JSON.stringify(emptySync).includes(syncRecoveryCanary))
    assert.equal(requests.length, 0)
    assert.equal(syncHttpCalls.length, 0)
    assert.equal(calls.length, 0)
    assert.deepEqual(await readdir(profile), [])
    await service.close()
    assert.equal(syncCloses, 1)

    // With persisted signed-in account.json: syncStatus lazily reads disk with zero network,
    // syncNow uses official backend with scoped token + settings patch, syncCopy uses host clipboard seam.
    await mkdir(remote, { recursive: true })
    await writeFile(
      file,
      JSON.stringify({
        version: 1,
        profile: { id: 'acct-alpha', email: 'dev@example.test', name: 'Dev', avatarUrl: null },
        subscription: 'active',
        token: hidden + '-refresh',
        encrypted: false,
        plainText: true,
      }),
      'utf8',
    )
    requests.length = 0
    syncHttpCalls.length = 0
    syncInvalidations = 0
    syncCloses = 0
    cloud = true
    service = new SyncFixture(ctx, mockRuntime)
    instances.push(service)

    const readySync = verifyPublic(await service.handle(3, ++token, { action: 'syncStatus' }))
    assert.equal(readySync.state, 'ready')
    assert.equal(readySync.hasKey, true)
    assert.ok(!JSON.stringify(readySync).includes('acct-alpha'))
    assert.ok(!JSON.stringify(readySync).includes(syncRecoveryCanary))
    const compare = {
      action: 'syncCompare',
      revision: readySync.revision,
      ticket: 'a'.repeat(32),
      entries: [{ index: 0, reference: '1234abcd' }],
    }
    const comparison = verifyPublic(await service.handle(3, ++token, compare))
    assert.deepEqual(comparison, {
      action: 'syncCompare',
      revision: readySync.revision,
      items: [
        {
          index: 0,
          reference: '1234abcd',
          detectedAt: 11,
          local: { text: 'Example', truncated: false },
          remote: null,
        },
      ],
    })
    await assert.rejects(service.handle(3, ++token, { ...compare, path: 'unlisted' }), {
      code: 'invalid_request',
    })
    assert.equal(requests.length, 0)
    assert.equal(syncHttpCalls.length, 0)
    assert.equal(syncInvalidations, 0)

    const synced = verifyPublic(
      await service.handle(3, ++token, {
        action: 'syncNow',
        confirmed: true,
        revision: readySync.revision,
      }),
    )
    assert.equal(synced.state, 'ready')
    assert.equal(readyCalls, 1)
    assert.deepEqual(appliedPatches, [{ appearance: { theme: 'light' } }])
    assert.deepEqual(requests, ['/api/oauth/token'])
    assert.equal(syncHttpCalls.length, 2)
    assert.equal(syncHttpCalls[0].url, 'https://www.kettu.sh/api/v1/sync/status')
    assert.equal(syncHttpCalls[0].redirect, 'error')
    assert.equal(syncHttpCalls[0].auth, `Bearer ${hidden}-access`)
    assert.equal(
      syncHttpCalls[1].url,
      'https://www.kettu.sh/api/v1/sync/items/settings/preferences',
    )
    assert.equal(syncHttpCalls[1].method, 'PUT')
    assert.equal(syncHttpCalls[1].redirect, 'error')
    assert.equal(syncHttpCalls[1].auth, `Bearer ${hidden}-access`)
    assert.ok(syncHttpCalls[1].deviceId)

    // Backend blocks reset() and 3xx redirects.
    await assert.rejects(() => activeSyncBackend.reset(), restricted)
    syncHttpMode = 'redirect'
    await assert.rejects(() => activeSyncBackend.status(), {
      name: 'SyncBackendError',
      code: 'network',
    })
    syncHttpMode = 'ok'

    // syncCopy invokes clipboard seam and omits recovery code from wire response.
    const copied = verifyPublic(
      await service.handle(3, ++token, {
        action: 'syncCopy',
        confirmed: true,
        revision: synced.revision,
      }),
    )
    assert.equal(copied.copied, true)
    assert.ok(!JSON.stringify(copied).includes(syncRecoveryCanary))
    assert.equal(clipboardCopies.at(-1).code, syncRecoveryCanary)

    // Cloud disable invalidates sync and aborts in-flight backend & clipboard operations.
    const inflightBackend = activeSyncBackend
    const disableGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    syncRequestGate = disableGate
    const inflightSyncReq = inflightBackend.status()
    await disableGate.entered.promise
    const invBeforeDisable = syncInvalidations
    cloud = false
    for (const listener of cloudDisableListeners) listener()
    assert.equal(syncInvalidations, invBeforeDisable + 1)
    await assert.rejects(() => inflightSyncReq, { name: 'AbortError' })
    disableGate.resume.resolve()
    cloud = true

    // In-flight clipboard copy is aborted when signing out; old backend bound to acct-alpha stays rejected.
    const signOutClipGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    clipboardGate = signOutClipGate
    const pendingCopy = assert.rejects(
      service.handle(3, ++token, {
        action: 'syncCopy',
        confirmed: true,
        revision: copied.revision,
      }),
      { name: 'PreviewError', code: 'request_failed' },
    )
    await signOutClipGate.entered.promise
    const invBeforeSignOut = syncInvalidations
    await send('sign-out')
    assert.ok(syncInvalidations > invBeforeSignOut)
    await pendingCopy
    signOutClipGate.resume.resolve()
    await assert.rejects(() => inflightBackend.status(), { name: 'AbortError' })

    // Signing in to a new account (acct-beta) invalidates sync and cannot reuse acct-alpha's backend.
    currentAccountId = 'acct-beta'
    const invBeforeSignIn = syncInvalidations
    await send('sign-in')
    saving = Promise.withResolvers()
    const signInDone = callback(opened.at(-1))
    await saving.promise
    await signInDone
    assert.ok(syncInvalidations > invBeforeSignIn)
    assert.equal(capturedDeps.accountId(), 'acct-beta')
    await assert.rejects(() => inflightBackend.status(), { name: 'AbortError' })

    await service.close()
    assert.equal(syncCloses, 1)
    await assert.rejects(service.handle(3, ++token, { action: 'syncStatus' }), restricted)

    // Symlinked remote/ blocks sync deviceId loading as well.
    ctx.profile = redirected
    const symSyncService = new SyncFixture(ctx, mockRuntime)
    instances.push(symSyncService)
    const symStatus = verifyPublic(
      await symSyncService.handle(3, ++token, { action: 'syncStatus' }),
    )
    assert.equal(symStatus.state, 'signed-out')
    await assert.rejects(() => capturedDeps.deviceId(), restricted)
    await symSyncService.close()

    // Real LiveConfigSync integration for local read-only syncStatus (uses default dynamic import in bundled verify.mjs).
    ctx.profile = profile
    await rm(remote, { recursive: true, force: true })
    requests.length = 0
    class RealSyncFixture extends Fixture {
      async createSync(deps) {
        if (LiveConfigSync) return new LiveConfigSync(deps)
        return super.createSync(deps)
      }
    }
    const realSyncService = new RealSyncFixture(ctx, mockRuntime)
    instances.push(realSyncService)
    cloud = false
    const realCloudOff = verifyPublic(
      await realSyncService.handle(3, ++token, { action: 'syncStatus' }),
    )
    assert.equal(realCloudOff.action, 'sync')
    assert.equal(realCloudOff.state, 'cloud-off')
    assert.equal(realCloudOff.hasKey, false)
    cloud = true
    const realSignedOut = verifyPublic(
      await realSyncService.handle(3, ++token, { action: 'syncStatus' }),
    )
    assert.equal(realSignedOut.action, 'sync')
    assert.equal(realSignedOut.state, 'signed-out')
    assert.equal(realSignedOut.hasKey, false)
    assert.equal(requests.length, 0)
    await realSyncService.close()

    // A signed-out user with Kettu Cloud switched off can still review a
    // local storage plugin, keep the choice and revoke it on the next run.
    cloud = false
    const local = path.join(root, 'local-plugin')
    await mkdir(local)
    const protectedValues = new Map()
    const cipher = {
      available: async () => true,
      plainText: () => false,
      async encrypt(text) {
        const id = 'fixture-' + protectedValues.size
        protectedValues.set(id, text)
        return Buffer.from(id)
      },
      async decrypt(buffer) {
        const result = protectedValues.get(buffer.toString())
        assert.equal(typeof result, 'string')
        return { result }
      },
    }
    const pluginId = 'p0123456789ab'
    const plugin = {
      id: 'plugin:' + pluginId + ':cloud',
      pluginId,
      backendId: 'cloud',
      name: 'Archive',
    }
    const storageCalls = []
    let agentsGate
    const runtime = {
      profile: local,
      settings: { snapshot: () => ({ remote: { ownRelays: [], relayOrder: [] } }) },
      async agentsReady() {
        if (agentsGate) {
          agentsGate.entered.resolve()
          await agentsGate.resume.promise
        }
      },
      syncRelaySecrets: () => {
        throw new Error('unexpected relay credential read')
      },
      syncPlugins: {
        list: () => [plugin],
        async invoke(call) {
          storageCalls.push(call.action)
          assert.equal(call.backendId, plugin.id)
          assert.ok(!JSON.stringify(call).includes(hidden))
          assert.equal(call.action, 'getStatus')
          return {
            ok: true,
            result: {
              generation: 1,
              nextRevision: 0,
              itemCount: 0,
              usedBytes: 0,
              quotaBytes: null,
            },
          }
        },
      },
    }
    const resumed = []
    class GuestFixture extends SyncFixture {
      async createSync(deps) {
        const instance = await super.createSync(deps)
        return {
          ...instance,
          async resume() {
            resumed.push(deps.accountId())
          },
        }
      }
    }
    const openLocal = () => {
      const next = new GuestFixture({ ...ctx, profile: local }, runtime, {}, cipher)
      instances.push(next)
      return next
    }
    requests.length = 0
    syncHttpCalls.length = 0
    service = openLocal()
    const catalog = { action: 'syncBackends' }
    const listing = verifyPublic(await service.handle(3, ++token, catalog))
    assert.equal(listing.selected, 0)
    assert.deepEqual(
      listing.items.map((o) => o.kind),
      ['official', 'plugin'],
    )
    assert.deepEqual(await readdir(local), [])
    agentsGate = { entered: Promise.withResolvers(), resume: Promise.withResolvers() }
    const selection = service.handle(3, ++token, {
      ...catalog,
      index: 1,
      revision: listing.revision,
    })
    await agentsGate.entered.promise
    await assert.rejects(service.handle(3, ++token, catalog), { code: 'session_busy' })
    await assert.rejects(service.handle(3, ++token, { action: 'syncStatus' }), {
      code: 'session_busy',
    })
    agentsGate.resume.resolve()
    agentsGate = undefined
    assert.equal((await selection).selected, 1)
    const localStatus = verifyPublic(await service.handle(3, ++token, { action: 'syncStatus' }))
    const localScope = capturedDeps.accountId()
    assert.equal(localStatus.state, 'ready')
    assert.equal(capturedDeps.cloud(), true)
    assert.match(localScope, /^local-vault-[0-9a-f]{64}$/)
    assert.ok(!JSON.stringify(localStatus).includes(localScope))
    assert.deepEqual(storageCalls, [])
    await service.close()

    service = openLocal()
    await service.resumeSync()
    assert.deepEqual(resumed, [localScope])
    await service.handle(3, ++token, { action: 'syncStatus' })
    assert.equal(capturedDeps.accountId(), localScope)
    const restored = await service.handle(3, ++token, catalog)
    assert.equal(restored.selected, 1)
    const localBackend = capturedDeps.backend(
      'device1',
      localScope,
      new globalThis.AbortController().signal,
    )
    await localBackend.status()
    assert.deepEqual(storageCalls, ['getStatus'])
    const toDefault = await service.handle(3, ++token, {
      ...catalog,
      index: 0,
      revision: restored.revision,
    })
    assert.equal(toDefault.selected, 0)
    assert.equal(capturedDeps.accountId(), null)
    assert.equal(capturedDeps.cloud(), false)
    await assert.rejects(localBackend.status(), restricted)
    assert.deepEqual(storageCalls, ['getStatus'])
    assert.equal((await service.handle(3, ++token, { action: 'syncStatus' })).state, 'cloud-off')
    await service.resumeSync()
    assert.deepEqual(resumed, [localScope])
    assert.equal(requests.length, 0)
    assert.equal(syncHttpCalls.length, 0)
    await service.close()

    // Reactive runtime.pluginRemote linkage: propagates plugin sync state to both
    // LocalSyncBackends and createSyncDeps, invalidates & aborts on removal, and
    // cleanly unsubscribes on AccountService.close().
    const reactiveDir = path.join(root, 'reactive-plugin')
    await mkdir(reactiveDir)
    const pluginBId = 'p9876543210cd'
    const pluginB = {
      id: 'plugin:' + pluginBId + ':vault',
      pluginId: pluginBId,
      backendId: 'vault',
      name: 'Mirror',
    }
    let livePluginList = [plugin]
    const pluginListeners = new Set()
    const pluginRemoteSource = {
      pluginSyncBackends: () => livePluginList.map((entry) => ({ ...entry })),
      subscribeSyncBackends(listener) {
        pluginListeners.add(listener)
        return () => pluginListeners.delete(listener)
      },
    }
    const emitPluginBackends = (next) => {
      livePluginList = next
      for (const listener of [...pluginListeners]) {
        listener(next.map((entry) => ({ ...entry })))
      }
    }
    const reactiveRuntime = {
      ...runtime,
      profile: reactiveDir,
      pluginRemote: pluginRemoteSource,
      syncPlugins: {
        // Deliberately empty fallback to prove LocalSyncBackends reads pluginRemote state.
        list: () => [],
        invoke: runtime.syncPlugins.invoke,
      },
    }
    let reactiveSubAttached = false
    class ReactiveSyncFixture extends GuestFixture {
      async createSync(deps) {
        const instance = await super.createSync(deps)
        assert.equal(deps.pluginBackends, pluginRemoteSource)
        const unsub = deps.pluginBackends?.subscribeSyncBackends(() => {})
        reactiveSubAttached = true
        return {
          ...instance,
          async close() {
            unsub?.()
            reactiveSubAttached = false
            await instance.close()
          },
        }
      }
    }
    syncInvalidations = 0
    storageCalls.length = 0
    service = new ReactiveSyncFixture({ ...ctx, profile: reactiveDir }, reactiveRuntime, {}, cipher)
    instances.push(service)
    assert.equal(pluginListeners.size, 1, 'LocalSyncBackends must subscribe to pluginRemote')

    const reactiveMenu = verifyPublic(await service.handle(3, ++token, catalog))
    assert.equal(reactiveMenu.selected, 0)
    assert.deepEqual(
      reactiveMenu.items.map((o) => o.name),
      ['', 'Archive'],
    )
    const pickedReactive = verifyPublic(
      await service.handle(3, ++token, {
        ...catalog,
        index: 1,
        revision: reactiveMenu.revision,
      }),
    )
    assert.equal(pickedReactive.selected, 1)
    await service.handle(3, ++token, { action: 'syncStatus' })
    assert.equal(reactiveSubAttached, true)
    assert.equal(pluginListeners.size, 2, 'LocalSyncBackends and sync must both subscribe')

    const reactiveScope = capturedDeps.accountId()
    const reactiveBackend = capturedDeps.backend(
      'device-reactive',
      reactiveScope,
      new globalThis.AbortController().signal,
    )
    await reactiveBackend.status()
    assert.deepEqual(storageCalls, ['getStatus'])

    // Adding an unrelated plugin invalidates stale menu revisions without aborting active sync.
    const invBeforeUnrelated = syncInvalidations
    emitPluginBackends([plugin, pluginB])
    assert.equal(syncInvalidations, invBeforeUnrelated)
    await assert.rejects(
      service.handle(3, ++token, { ...catalog, index: 0, revision: pickedReactive.revision }),
      { code: 'conflict' },
    )
    await reactiveBackend.status()
    assert.equal(storageCalls.length, 2)
    const menuWithTwo = verifyPublic(await service.handle(3, ++token, catalog))
    assert.equal(menuWithTwo.selected, 1)
    assert.deepEqual(
      menuWithTwo.items.map((o) => o.name),
      ['', 'Archive', 'Mirror'],
    )

    // Removing the selected plugin immediately invalidates sync, aborts backend, and clears selection.
    const invBeforeRemove = syncInvalidations
    emitPluginBackends([pluginB])
    assert.equal(syncInvalidations, invBeforeRemove + 1)
    await assert.rejects(() => reactiveBackend.status(), restricted)
    const menuAfterRemove = verifyPublic(await service.handle(3, ++token, catalog))
    assert.equal(menuAfterRemove.selected, null)
    assert.deepEqual(
      menuAfterRemove.items.map((o) => o.name),
      ['', 'Mirror'],
    )

    // Re-enabling the selected plugin restores selection without recreating the vault scope.
    emitPluginBackends([plugin, pluginB])
    const menuRestored = verifyPublic(await service.handle(3, ++token, catalog))
    assert.equal(menuRestored.selected, 1)

    // Closing AccountService unsubscribes both LocalSyncBackends and LiveConfigSync cleanly.
    await service.close()
    assert.equal(pluginListeners.size, 0, 'close() must release all pluginRemote subscriptions')
    assert.equal(reactiveSubAttached, false)
    emitPluginBackends([])
    assert.equal(syncInvalidations, invBeforeRemove + 1)

    // Preserve anonymous marketplaceCatalog access & public request boundary on AccountService.
    cloud = false
    let catalogFlag = true
    const marketRequests = []
    class MarketFixture extends AccountService {
      async request(url, init) {
        marketRequests.push({ url, init })
        return Response.json({ ok: true })
      }
    }
    const marketSvc = new MarketFixture({
      ...ctx,
      cloud: () => cloud,
      marketplaceCatalog: () => catalogFlag,
    })
    instances.push(marketSvc)
    assert.equal(marketSvc.cloudEnabled(), false)
    assert.equal(marketSvc.catalogEnabled(), true)
    const pubRes = await marketSvc.marketFetch(
      'https://www.kettu.sh/api/v1/marketplace/directory',
      { method: 'GET' },
      true,
    )
    assert.equal(pubRes.status, 200)
    assert.equal(marketRequests.length, 1)
    assert.equal(marketRequests[0].init.credentials, 'omit')
    assert.equal(marketRequests[0].init.referrerPolicy, 'no-referrer')
    assert.equal(marketRequests[0].init.cache, 'no-store')
    assert.throws(
      () =>
        marketSvc.marketFetch(
          'https://www.kettu.sh/api/v1/marketplace/directory',
          { method: 'POST' },
          true,
        ),
      restricted,
    )
    assert.throws(
      () =>
        marketSvc.marketFetch(
          'https://www.kettu.sh/api/v1/marketplace/directory',
          { method: 'GET' },
          false,
        ),
      restricted,
    )
    catalogFlag = false
    assert.equal(marketSvc.catalogEnabled(), false)
    assert.throws(
      () =>
        marketSvc.marketFetch(
          'https://www.kettu.sh/api/v1/marketplace/directory',
          { method: 'GET' },
          true,
        ),
      restricted,
    )
    await marketSvc.close()
  } finally {
    for (const instance of instances) await instance.close()
    await rm(root, { recursive: true, force: true })
  }
}

export async function verifyMarketNetwork({ AccountService, installNetwork }) {
  const url = 'https://www.kettu.sh/api/v1/marketplace/directory'
  let cloud = false
  const profile = await mkdtemp(path.join(tmpdir(), 'kettu-market-network-'))
  const account = new AccountService({
    profile,
    locale: () => 'en',
    emit() {},
    port: { request: async () => [] },
    cloud: () => cloud,
    marketplaceCatalog: () => true,
  })
  const requests = []
  const release = installNetwork({
    async fetch(target, init) {
      requests.push({ target, init })
      if (new URL(target).pathname === '/api/oauth/token') {
        assert.equal(init.redirect, 'error')
        return Response.json({
          access_token: 'test-access',
          refresh_token: 'test-refresh',
          expires_in: 3600,
        })
      }
      return Response.json({ route: 'host' })
    },
  })
  const direct = globalThis.fetch
  globalThis.fetch = async () => Response.json({ route: 'direct' })
  try {
    const controller = new AbortController()
    const publicPage = await account.marketFetch(url, { signal: controller.signal }, true)
    assert.equal((await publicPage.json()).route, 'host')
    assert.equal(requests[0].target, url)
    assert.equal(requests[0].init.credentials, 'omit')
    controller.abort()
    assert.equal(requests[0].init.signal.aborted, true)

    cloud = true
    await mkdir(path.join(profile, 'remote'))
    await writeFile(
      path.join(profile, 'remote', 'account.json'),
      JSON.stringify({
        version: 1,
        profile: { id: 'market-test', name: 'Test', email: 'market@example.test', avatarUrl: null },
        subscription: 'active',
        token: 'test-refresh',
        encrypted: false,
        plainText: true,
      }),
    )
    const signedInPage = await account.withAccessToken(
      () => account.marketFetch(url, { method: 'GET' }),
      () => false,
    )
    assert.equal(new URL(requests[1].target).pathname, '/api/oauth/token')
    assert.equal(requests[2].target, url)
    assert.equal((await signedInPage.json()).route, 'host')
    assert.equal(requests[2].init.signal.aborted, false)
    const unrelated = await account.request('https://www.kettu.sh/', {})
    assert.equal((await unrelated.json()).route, 'direct')
    await account.close()
    assert.equal(requests[2].init.signal.aborted, true)
    assert.throws(() => account.marketFetch(url, {}, true), restricted)
    assert.equal(requests.length, 3)
  } finally {
    globalThis.fetch = direct
    release()
    await account.close()
    await rm(profile, { recursive: true, force: true })
  }
}

async function verifyRealPluginSync(deps) {
  const {
    AccountService,
    LiveConfigSync,
    LivePluginRemote,
    PluginSyncBackendDispatcher,
    PluginManager,
    loadEngine,
    HOST_FUNCTIONS,
    pluginSyncBackendId,
    syncBackendTrigger,
  } = deps
  const { createRequire } = await import('node:module')
  const wasmPath = createRequire(import.meta.url).resolve(
    '@jitl/quickjs-wasmfile-release-sync/wasm',
  )
  const engine = await loadEngine(new Uint8Array(await readFile(wasmPath)))
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-real-plugin-sync-'))
  const profileA = path.join(root, 'device-a')
  const profileB = path.join(root, 'device-b')
  await mkdir(profileA, { recursive: true })
  await mkdir(profileB, { recursive: true })

  const pluginId = 'p1a2b3c4d5e6f'
  const backendLocalId = 'qjs-vault'
  const fullBackendId = pluginSyncBackendId(pluginId, backendLocalId)
  const backendDecl = {
    id: backendLocalId,
    title: 'QuickJS Vault',
    description: 'Zero-knowledge QuickJS storage backend',
  }
  const backendInfo = {
    id: fullBackendId,
    pluginId,
    backendId: backendLocalId,
    name: 'QuickJS Vault',
    description: 'Zero-knowledge QuickJS storage backend',
  }

  // Real QuickJS sync-backend plugin implementing all 6 zero-knowledge sync.* events.
  const pluginSource = `
    let generation = 1
    let nextRevision = 1
    const items = new Map()
    const observedPuts = []
    const keyOf = (domain, itemId) => domain + '\\0' + itemId
    const usedBytes = () => {
      let sum = 0
      for (const entry of items.values()) if (!entry.deleted) sum += entry.sizeBytes
      return sum
    }
    const decodedBytes = (b64) => {
      const pad = b64.endsWith('==') ? 2 : b64.endsWith('=') ? 1 : 0
      return Math.max(0, Math.floor((b64.length * 3) / 4) - pad)
    }
    kettu.on('sync.getStatus', () => ({
      generation,
      nextRevision,
      itemCount: [...items.values()].filter((it) => !it.deleted).length,
      usedBytes: usedBytes(),
      quotaBytes: 4 * 1024 * 1024,
    }))
    kettu.on('sync.listItems', (req) => {
      const since = req.sinceRevision || 0
      const all = [...items.values()]
        .filter((it) => it.revision > since)
        .sort((a, b) => a.revision - b.revision)
      const slice = all.slice(0, 1)
      const latestRevision =
        slice.length > 0 ? slice[slice.length - 1].revision : Math.max(since, nextRevision - 1)
      return {
        generation,
        latestRevision,
        hasMore: all.length > slice.length,
        items: slice.map(({ ciphertextBase64, ...meta }) => meta),
      }
    })
    kettu.on('sync.getItem', (req) => {
      const entry = items.get(keyOf(req.domain, req.itemId))
      return entry ? { ...entry } : null
    })
    kettu.on('sync.putItem', (req) => {
      observedPuts.push({ ...req })
      const key = keyOf(req.domain, req.itemId)
      const existing = items.get(key)
      if (req.expectedEtag === null && existing && !existing.deleted) {
        return {
          ok: false,
          conflict: true,
          currentEtag: existing.etag,
          currentRevision: existing.revision,
        }
      }
      if (
        typeof req.expectedEtag === 'string' &&
        existing &&
        !existing.deleted &&
        existing.etag !== req.expectedEtag
      ) {
        return {
          ok: false,
          conflict: true,
          currentEtag: existing.etag,
          currentRevision: existing.revision,
        }
      }
      const revision = nextRevision++
      const etag = 'qjs-etag-' + revision
      const sizeBytes = decodedBytes(req.ciphertextBase64)
      const updatedAt = 1700000000000 + revision
      items.set(key, {
        domain: req.domain,
        itemId: req.itemId,
        schemaVersion: req.schemaVersion,
        etag,
        revision,
        updatedAt,
        deleted: false,
        tombstoneExpiresAt: null,
        sizeBytes,
        deviceId: req.deviceId || null,
        ciphertextBase64: req.ciphertextBase64,
      })
      return { ok: true, etag, revision, sizeBytes, updatedAt }
    })
    kettu.on('sync.deleteItem', (req) => {
      const key = keyOf(req.domain, req.itemId)
      const existing = items.get(key)
      if (
        typeof req.expectedEtag === 'string' &&
        existing &&
        !existing.deleted &&
        existing.etag !== req.expectedEtag
      ) {
        return {
          ok: false,
          conflict: true,
          currentEtag: existing.etag,
          currentRevision: existing.revision,
        }
      }
      const revision = nextRevision++
      const etag = 'qjs-del-' + revision
      const tombstoneExpiresAt = 1700000000000 + revision + 86_400_000
      items.set(key, {
        domain: req.domain,
        itemId: req.itemId,
        schemaVersion: existing ? existing.schemaVersion : 1,
        etag,
        revision,
        updatedAt: 1700000000000 + revision,
        deleted: true,
        tombstoneExpiresAt,
        sizeBytes: 0,
        deviceId: req.deviceId || null,
        ciphertextBase64: '',
      })
      return { ok: true, revision, etag, tombstoneExpiresAt }
    })
    kettu.on('sync.resetVault', () => {
      items.clear()
      generation += 1
      nextRevision = 1
      return { generation, nextRevision, updatedAt: 1700000000000 }
    })
    exports.dumpObserved = () => observedPuts
  `

  let pluginEnabled = true
  const scriptPath = `/${pluginId}.js`
  const manager = new PluginManager({
    engine,
    functions: HOST_FUNCTIONS,
    forward: async () => null,
    readScript: async (file) => {
      assert.equal(file, scriptPath)
      return pluginSource
    },
    log: () => {},
    onStatus: () => {},
    limits: { callMs: 2_000, answerMs: 5_000, memoryBytes: 32 * 1024 * 1024 },
  })
  const pluginSpec = {
    id: pluginId,
    scriptPath,
    activation: [syncBackendTrigger(backendLocalId)],
  }
  const dispatcher = new PluginSyncBackendDispatcher({
    client: {
      activate: (id, trigger) => {
        assert.equal(id, pluginId)
        return manager.activate(pluginSpec, trigger)
      },
      hookReply: (id, name, payload, deadline) => manager.hook(id, name, payload, deadline),
    },
    syncBackendOf: (id) => (pluginEnabled && id === pluginId ? backendDecl : null),
    log: () => {},
  })

  const dummyHub = {
    openDataStream: async () => {
      throw new Error('unexpected remote hub call')
    },
    knownHosts: () => [],
    deviceId: () => null,
    viaOfHost: () => 'relay',
  }
  const pluginRemote = new LivePluginRemote(dummyHub)
  let pluginRemoteListenerCount = 0
  const countedPluginRemote = {
    pluginSyncBackends: () => pluginRemote.pluginSyncBackends(),
    subscribeSyncBackends(listener) {
      pluginRemoteListenerCount += 1
      const unsub = pluginRemote.subscribeSyncBackends(listener)
      let active = true
      return () => {
        if (!active) return
        active = false
        pluginRemoteListenerCount -= 1
        unsub()
      }
    },
  }
  const mockHost = {
    pluginRemoteResult: () => {},
    deliverPluginRemoteMessage: () => {},
  }
  pluginRemote.bind(mockHost)
  pluginRemote.handle(mockHost, {
    type: 'host:plugin-state',
    syncBackends: [backendInfo],
    permissions: {},
    titles: { [pluginId]: 'QuickJS Vault' },
  })

  const makeCipher = () => {
    const sealed = new Map()
    return {
      available: async () => true,
      plainText: () => false,
      async encrypt(text) {
        const key = 'seal-' + sealed.size
        sealed.set(key, text)
        return Buffer.from(key)
      },
      async decrypt(buf) {
        const result = sealed.get(buf.toString())
        assert.equal(typeof result, 'string')
        return { result }
      },
    }
  }

  const createDevice = (profileDir, initialSettings) => {
    const state = {
      settings: structuredClone(initialSettings),
      appliedPatches: [],
      copiedCodes: [],
    }
    const cipher = makeCipher()
    const ctx = {
      profile: profileDir,
      locale: () => 'en',
      cloud: () => false,
      emit: () => {},
      port: {
        request: async () => [],
      },
    }
    const runtime = {
      profile: profileDir,
      pluginRemote: countedPluginRemote,
      settings: {
        snapshot: () => structuredClone(state.settings),
        applyExternalPatch: async (patch) => {
          state.appliedPatches.push(structuredClone(patch))
          for (const [section, fields] of Object.entries(patch)) {
            if (fields && typeof fields === 'object') {
              state.settings[section] = { ...(state.settings[section] ?? {}), ...fields }
            }
          }
          return { applied: true }
        },
      },
      agentsReady: async () => {},
      syncRelaySecrets: () => {
        throw new Error('unexpected relay credential read')
      },
      syncPlugins: {
        list: () => (pluginEnabled ? [backendInfo] : []),
        invoke: (call) => dispatcher.invoke(call),
      },
    }
    class RealPluginAccount extends AccountService {
      async request() {
        throw new Error('unexpected network call to official Kettu Cloud')
      }
      async copyRecoveryCode(code) {
        state.copiedCodes.push(code)
      }
      async createSync(syncDeps) {
        return new LiveConfigSync({ ...syncDeps, cipher })
      }
    }
    const service = new RealPluginAccount(ctx, runtime, undefined, cipher)
    return { service, state }
  }

  let deviceA
  let deviceB
  let seq = 1000
  try {
    deviceA = createDevice(profileA, {
      general: { language: 'zh-CN' },
      appearance: { theme: 'light' },
      remote: { ownRelays: [], relayOrder: [] },
    })
    deviceB = createDevice(profileB, {
      general: { language: 'en' },
      appearance: { theme: 'dark' },
      remote: { ownRelays: [], relayOrder: [] },
    })

    // 1. Device A discovers and selects the real QuickJS sync backend via pluginRemote state.
    const menuA = verifyPublic(await deviceA.service.handle(3, ++seq, { action: 'syncBackends' }))
    assert.equal(menuA.selected, 0)
    assert.deepEqual(
      menuA.items.map((item) => ({ kind: item.kind, name: item.name })),
      [
        { kind: 'official', name: '' },
        { kind: 'plugin', name: 'QuickJS Vault' },
      ],
    )
    const pickedA = verifyPublic(
      await deviceA.service.handle(3, ++seq, {
        action: 'syncBackends',
        index: 1,
        revision: menuA.revision,
      }),
    )
    assert.equal(pickedA.selected, 1)

    // 2. Device A creates an E2EE key, copies recovery code, enables sync, and pushes encrypted settings.
    const statusA0 = verifyPublic(await deviceA.service.handle(3, ++seq, { action: 'syncStatus' }))
    assert.equal(statusA0.state, 'no-key')
    assert.equal(statusA0.hasKey, false)

    const createdA = verifyPublic(
      await deviceA.service.handle(3, ++seq, {
        action: 'syncCreate',
        confirmed: true,
        revision: statusA0.revision,
      }),
    )
    assert.equal(createdA.state, 'ready')
    assert.equal(createdA.hasKey, true)

    const copiedA = verifyPublic(
      await deviceA.service.handle(3, ++seq, {
        action: 'syncCopy',
        confirmed: true,
        revision: createdA.revision,
      }),
    )
    assert.equal(copiedA.copied, true)
    assert.equal(deviceA.state.copiedCodes.length, 1)
    const recoveryCode = deviceA.state.copiedCodes[0]
    assert.ok(!JSON.stringify(copiedA).includes(recoveryCode))

    const configuredA = verifyPublic(
      await deviceA.service.handle(3, ++seq, {
        action: 'syncConfigure',
        confirmed: true,
        revision: copiedA.revision,
        preferences: {
          enabled: true,
          relayPush: false,
          settings: true,
          clientPrefs: false,
          layout: false,
          usage: false,
          terminal: false,
        },
      }),
    )
    assert.equal(configuredA.state, 'ready')
    assert.ok(
      (configuredA.pushed ?? 0) >= 1,
      `Device A syncConfigure must push encrypted settings to QuickJS plugin, got ${JSON.stringify(configuredA)}`,
    )

    // Mutate a synced preference on Device A and push incrementally via explicit syncNow.
    deviceA.state.settings.appearance.textSize = 15
    const pushedA = verifyPublic(
      await deviceA.service.handle(3, ++seq, {
        action: 'syncNow',
        confirmed: true,
        revision: configuredA.revision,
      }),
    )
    assert.equal(pushedA.state, 'ready')
    assert.ok(
      (pushedA.pushed ?? 0) >= 1,
      `Device A syncNow must push updated setting to QuickJS plugin, got ${JSON.stringify(pushedA)}`,
    )

    // Zero-knowledge check: QuickJS plugin received only ciphertext, never plaintext or recovery code.
    const observed = await manager.call(pluginId, 'dumpObserved', [], 'call')
    assert.ok(Array.isArray(observed) && observed.length >= 1)
    const observedText = JSON.stringify(observed)
    assert.ok(!observedText.includes('zh-CN'))
    assert.ok(!observedText.includes('light'))
    assert.ok(!observedText.includes(recoveryCode))

    // 3. Device B selects the same QuickJS plugin, restores with recovery code, and pulls settings.
    const menuB = verifyPublic(await deviceB.service.handle(3, ++seq, { action: 'syncBackends' }))
    const pickedB = verifyPublic(
      await deviceB.service.handle(3, ++seq, {
        action: 'syncBackends',
        index: 1,
        revision: menuB.revision,
      }),
    )
    assert.equal(pickedB.selected, 1)

    const statusB0 = verifyPublic(await deviceB.service.handle(3, ++seq, { action: 'syncStatus' }))
    assert.equal(statusB0.state, 'no-key')

    const restoredB = verifyPublic(
      await deviceB.service.handle(3, ++seq, {
        action: 'syncRestore',
        confirmed: true,
        revision: statusB0.revision,
        recoveryCode,
      }),
    )
    assert.equal(restoredB.state, 'ready')
    assert.equal(restoredB.hasKey, true)

    const configuredB = verifyPublic(
      await deviceB.service.handle(3, ++seq, {
        action: 'syncConfigure',
        confirmed: true,
        revision: restoredB.revision,
        preferences: {
          enabled: true,
          relayPush: false,
          settings: true,
          clientPrefs: false,
          layout: false,
          usage: false,
          terminal: false,
        },
      }),
    )
    assert.equal(configuredB.state, 'ready')
    assert.ok(
      (configuredB.pulled ?? 0) >= 1,
      `Device B must pull encrypted items from QuickJS plugin, got ${JSON.stringify(configuredB)}`,
    )
    assert.equal(deviceB.state.settings.general.language, 'zh-CN')
    assert.equal(deviceB.state.settings.appearance.theme, 'light')
    assert.equal(deviceB.state.settings.appearance.textSize, 15)

    // 4. Disabling the plugin via host:plugin-state invalidates sync & blocks syncNow with zero cloud fallback.
    pluginEnabled = false
    pluginRemote.handle(mockHost, {
      type: 'host:plugin-state',
      syncBackends: [],
      permissions: {},
      titles: {},
    })
    await assert.rejects(
      deviceA.service.handle(3, ++seq, {
        action: 'syncBackends',
        index: 0,
        revision: pickedA.revision,
      }),
      { code: 'conflict' },
    )
    const menuAfterDisable = verifyPublic(
      await deviceA.service.handle(3, ++seq, { action: 'syncBackends' }),
    )
    assert.equal(menuAfterDisable.selected, null)
    assert.deepEqual(
      menuAfterDisable.items.map((item) => item.kind),
      ['official'],
    )
    const statusWhileDisabled = verifyPublic(
      await deviceA.service.handle(3, ++seq, { action: 'syncStatus' }),
    )
    const failedSync = verifyPublic(
      await deviceA.service.handle(3, ++seq, {
        action: 'syncNow',
        confirmed: true,
        revision: statusWhileDisabled.revision,
      }),
    )
    assert.equal(failedSync.state, 'error')
    assert.equal(failedSync.problem, 'permissions')

    // 5. Re-enabling the plugin via host:plugin-state restores menu selection and live sync.
    pluginEnabled = true
    pluginRemote.handle(mockHost, {
      type: 'host:plugin-state',
      syncBackends: [backendInfo],
      permissions: {},
      titles: { [pluginId]: 'QuickJS Vault' },
    })
    const menuAfterReenable = verifyPublic(
      await deviceA.service.handle(3, ++seq, { action: 'syncBackends' }),
    )
    assert.equal(menuAfterReenable.selected, 1)
    const statusAfterReenable = verifyPublic(
      await deviceA.service.handle(3, ++seq, { action: 'syncStatus' }),
    )
    assert.equal(statusAfterReenable.state, 'ready')
    const syncedAgain = verifyPublic(
      await deviceA.service.handle(3, ++seq, {
        action: 'syncNow',
        confirmed: true,
        revision: statusAfterReenable.revision,
      }),
    )
    assert.equal(syncedAgain.state, 'ready')

    // 6. Closing both AccountService instances releases every pluginRemote subscription.
    assert.equal(pluginRemoteListenerCount, 4)
    await deviceA.service.close()
    await deviceB.service.close()
    assert.equal(pluginRemoteListenerCount, 0)
  } finally {
    await deviceA?.service.close().catch(() => {})
    await deviceB?.service.close().catch(() => {})
    await pluginRemote.close().catch(() => {})
    manager.clear()
    await rm(root, { recursive: true, force: true })
  }
}

/**
 * Verifies the full local `service: 'account'` -> `takeoverBot` closed loop through
 * AccountService -> LiveConfigSync -> WorkspaceSync -> ConfigSyncManager -> DesktopLocalSyncAdapter:
 *  - Synced remote backup takeover (restores persona + deferred Bot memory, claims ownership, pushes to vault, relocates former host)
 *  - Synced backup takes precedence over stale fallback
 *  - No synced backup + fallback with active sync key (instantiates locally, sanitizes image avatar, pushes claim)
 *  - Cloud off / no sync key + fallback (direct local instantiation without requiring cloud)
 *  - Missing backup without fallback fails cleanly with `not_found`
 *  - Post-takeover network failure still succeeds locally (`synced: false`)
 *  - Host apply failure surfaces `request_failed` without faking success
 */
export async function verifyBotTakeover(deps) {
  const { AccountService, LiveConfigSync } = deps
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-account-takeover-'))
  const profileA = path.join(root, 'device-a')
  const profileB = path.join(root, 'device-b')
  const profileOffline = path.join(root, 'device-offline')
  await mkdir(profileA, { recursive: true })
  await mkdir(profileB, { recursive: true })
  await mkdir(profileOffline, { recursive: true })

  const cipher = {
    available: async () => true,
    plainText: () => false,
    encrypt: async (value) => globalThis.Buffer.from('sealed:' + value, 'utf8'),
    decrypt: async (value) => {
      const text = value.toString('utf8')
      if (!text.startsWith('sealed:')) throw new Error('corrupt')
      return { result: text.slice('sealed:'.length), shouldReEncrypt: false }
    },
  }

  // In-memory encrypted cloud vault shared by Device A and Device B.
  const vaultItems = new Map()
  let vaultGen = 1
  let vaultSeq = 0
  let vaultPuts = 0
  let failVaultWrites = false
  const createVaultBackend = () => ({
    id: 'kettu-cloud',
    async status() {
      return {
        vaultGeneration: vaultGen,
        usedBytes: 0,
        quotaBytes: 1024 * 1024,
        itemCount: [...vaultItems.values()].filter((e) => !e.deleted).length,
      }
    },
    async list(params = {}) {
      const since = params.since ?? 0
      const items = [...vaultItems.values()]
        .filter((e) => (!params.domain || e.domain === params.domain) && e.cursor > since)
        .filter((e) => params.includeDeleted || !e.deleted)
        .map((e) => ({
          domain: e.domain,
          itemId: e.itemId,
          schemaVersion: e.schemaVersion,
          revision: e.revision,
          etag: e.etag,
          updatedAt: e.updatedAt,
          sizeBytes: e.ciphertext.byteLength,
          deleted: e.deleted,
        }))
      return { vaultGeneration: vaultGen, nextCursor: vaultSeq, items }
    },
    async get(domain, itemId) {
      const entry = vaultItems.get(`${domain}\0${itemId}`)
      if (!entry) return null
      if (entry.deleted) {
        return {
          deleted: true,
          revision: entry.revision,
          updatedAt: entry.updatedAt,
          etag: entry.etag,
        }
      }
      return {
        domain: entry.domain,
        itemId: entry.itemId,
        schemaVersion: entry.schemaVersion,
        revision: entry.revision,
        etag: entry.etag,
        updatedAt: entry.updatedAt,
        sizeBytes: entry.ciphertext.byteLength,
        deleted: false,
        ciphertext: new Uint8Array(entry.ciphertext),
      }
    },
    async put(params) {
      if (failVaultWrites) throw new TypeError('network offline')
      const key = `${params.domain}\0${params.itemId}`
      const prev = vaultItems.get(key)
      if (params.ifMatch && prev && prev.etag !== params.ifMatch) {
        return { ok: false, reason: 'etag_mismatch', currentEtag: prev.etag }
      }
      if (params.ifNoneMatch === '*' && prev && !prev.deleted) {
        return { ok: false, reason: 'etag_mismatch', currentEtag: prev.etag }
      }
      vaultSeq += 1
      vaultPuts += 1
      const etag = `etag-${vaultSeq}`
      const revision = (prev?.revision ?? 0) + 1
      const updatedAt = Date.now()
      vaultItems.set(key, {
        domain: params.domain,
        itemId: params.itemId,
        schemaVersion: params.schemaVersion,
        ciphertext: new Uint8Array(params.ciphertext),
        etag,
        revision,
        updatedAt,
        deleted: false,
        cursor: vaultSeq,
      })
      return { ok: true, etag, revision, updatedAt, vaultGeneration: vaultGen }
    },
    async delete(params) {
      if (failVaultWrites) throw new TypeError('network offline')
      const key = `${params.domain}\0${params.itemId}`
      const prev = vaultItems.get(key)
      vaultSeq += 1
      const etag = `etag-${vaultSeq}`
      const revision = (prev?.revision ?? 0) + 1
      const updatedAt = Date.now()
      if (prev) {
        vaultItems.set(key, { ...prev, deleted: true, etag, revision, updatedAt, cursor: vaultSeq })
      }
      return { ok: true, etag, revision, updatedAt, vaultGeneration: vaultGen }
    },
    async reset() {
      vaultItems.clear()
      vaultGen += 1
      return { vaultGeneration: vaultGen, usedBytes: 0 }
    },
  })

  const createDevice = (profileDir, options) => {
    const state = {
      cloud: options.cloud ?? true,
      accountId: options.accountId ?? 'acct-takeover-fixture',
      bots: structuredClone(options.bots ?? []),
      memories: structuredClone(options.memories ?? []),
      appliedRequests: [],
      copiedCodes: [],
      emitted: [],
      failNextBotApply: false,
      settings: {
        general: { language: 'en' },
        appearance: { theme: 'light', thisComputerName: options.computerName },
        remote: { ownRelays: [], relayOrder: [] },
        marketplace: { disabledBuiltinSkills: [], skills: [], mcp: [] },
        mcp: { kettu: { off: false, disabledGroups: [], disabledTools: [] } },
      },
    }
    const ctx = {
      profile: profileDir,
      locale: () => 'en',
      cloud: () => state.cloud,
      emit(id, data) {
        assert.equal(id, 0)
        state.emitted.push(verifyPublic(data))
      },
      port: {
        async request() {
          return []
        },
      },
    }
    const runtime = {
      profile: profileDir,
      agentsReady: async () => {},
      settings: {
        snapshot: () => structuredClone(state.settings),
        readTrustedSnapshot: async () => structuredClone(state.settings),
        applyExternalPatch: async () => ({ applied: true }),
      },
      ...(options.withoutConfigSync
        ? {}
        : {
            configSync: {
              readSnapshot: async (scopes) => ({
                unavailableScopes: [],
                botPersonas: scopes?.has('optional.botPersonas') ? structuredClone(state.bots) : [],
                memories: scopes?.has('memory') ? structuredClone(state.memories) : [],
                deletedMemories: [],
                plugins: [],
                customSkills: [],
                routines: [],
                modelProviders: [],
                projectMetas: [],
                pluginWorkflowIds: [],
              }),
              applyChanges: async (request) => {
                state.appliedRequests.push(structuredClone(request))
                const botOutcomes = []
                for (const item of request.botUpserts ?? []) {
                  if (state.failNextBotApply) {
                    state.failNextBotApply = false
                    botOutcomes.push({ status: 'failed', reason: 'disk_full' })
                    continue
                  }
                  const idx = state.bots.findIndex((b) => b.bot.id === item.id)
                  const nextEntry = {
                    bot: {
                      id: item.id,
                      name: item.name,
                      handle: item.handle,
                      description: item.description,
                      avatar: structuredClone(item.avatar),
                      agentId: item.agentId,
                      model: item.model,
                      effort: item.effort,
                      limits: structuredClone(item.limits),
                      grants: [],
                      syncMode: item.syncMode,
                      homeClaimedAt: item.homeClaimedAt,
                      ...(item.relocatedTo
                        ? { relocatedTo: structuredClone(item.relocatedTo) }
                        : {}),
                    },
                    roleMarkdown: item.roleMarkdown,
                  }
                  if (idx >= 0) state.bots[idx] = nextEntry
                  else state.bots.push(nextEntry)
                  botOutcomes.push({ status: 'applied' })
                }
                const memoryOutcomes = []
                for (const mem of request.memoryUpserts ?? []) {
                  if (mem.layer === 'bot' && !state.bots.some((b) => b.bot.id === mem.botId)) {
                    memoryOutcomes.push({ status: 'deferred', reason: 'bot_not_present' })
                    continue
                  }
                  const idx = state.memories.findIndex(
                    (m) => m.id === mem.id && m.layer === mem.layer && m.botId === mem.botId,
                  )
                  if (idx >= 0) state.memories[idx] = structuredClone(mem)
                  else state.memories.push(structuredClone(mem))
                  memoryOutcomes.push({ status: 'applied' })
                }
                return {
                  warnings: [],
                  outcomes: {
                    ...(botOutcomes.length ? { botUpserts: botOutcomes } : {}),
                    ...(memoryOutcomes.length ? { memoryUpserts: memoryOutcomes } : {}),
                  },
                }
              },
            },
          }),
    }

    class TakeoverAccount extends AccountService {
      async request() {
        throw new Error('unexpected network request')
      }
      async copyRecoveryCode(code) {
        state.copiedCodes.push(code)
      }
      async createSync(syncDeps) {
        return new LiveConfigSync({
          ...syncDeps,
          cloud: () => state.cloud,
          accountId: () => (state.cloud ? state.accountId : null),
          deviceId: async () => options.deviceId,
          backend: () => createVaultBackend(),
          cipher,
        })
      }
    }

    const service = new TakeoverAccount(ctx, runtime)
    return { service, state }
  }

  let devA
  let devB
  let devOffline
  let devNoBridge
  let seq = 2000

  const botOpsId = 'bot-ops12345'
  const botFallbackId = 'bot-fb123456'
  const botOfflineId = 'bot-off12345'
  const botFailApplyId = 'bot-err12345'
  const botNetFailId = 'bot-net12345'

  const makeRustFallback = (name, handle) => ({
    name,
    handle,
    description: 'Cached offline summary',
    avatar: { kind: 'image', file: 'local-only.png' },
    agentId: 'codex',
    model: 'gpt-5',
    effort: 'high',
    roleMarkdown: `# ${name}\nCached offline role.`,
    limits: {
      maxConcurrent: 2,
      maxDaily: 40,
      timeLimitMinutes: 30,
      maxUnattendedRounds: 8,
      inactivityLimitMinutes: null,
    },
  })

  try {
    devA = createDevice(profileA, {
      deviceId: 'takeover-dev-a',
      computerName: 'Studio Mac',
      bots: [
        {
          bot: {
            id: botOpsId,
            name: 'Ops Coordinator',
            handle: 'ops-coord',
            description: 'Synced full description from Studio Mac',
            avatar: { kind: 'preset', preset: 'owl', palette: 'indigo' },
            agentId: 'claude-code',
            model: 'claude-sonnet-4-5',
            effort: 'medium',
            limits: {
              maxConcurrent: 2,
              maxDaily: 50,
              timeLimitMinutes: 30,
              maxUnattendedRounds: 5,
            },
            grants: [],
            syncMode: 'single_host',
            homeClaimedAt: 1000,
          },
          roleMarkdown: '# Ops Coordinator\nAuthoritative synced role from Studio Mac.',
        },
      ],
      memories: [
        {
          kind: 'memory',
          layer: 'bot',
          botId: botOpsId,
          id: 'deploy-rule',
          title: 'Deploy rule',
          description: 'Always run smoke checks first',
          body: 'Verify health endpoint before shifting traffic.',
          source: { agentId: null, sessionId: null },
          updatedAt: 1200,
        },
      ],
    })
    devB = createDevice(profileB, {
      deviceId: 'takeover-dev-b',
      computerName: 'Travel Laptop',
    })
    devOffline = createDevice(profileOffline, {
      deviceId: 'takeover-dev-off',
      computerName: 'Offline PC',
      cloud: false,
      accountId: null,
    })
    devNoBridge = createDevice(profileOffline, {
      deviceId: 'takeover-dev-nobridge',
      computerName: 'No Bridge PC',
      withoutConfigSync: true,
    })

    // 1. Device A creates key, copies recovery code, enables botPersonas + memory sync, and uploads.
    let statusA = verifyPublic(await devA.service.handle(3, ++seq, { action: 'syncStatus' }))
    statusA = verifyPublic(
      await devA.service.handle(3, ++seq, {
        action: 'syncCreate',
        confirmed: true,
        revision: statusA.revision,
      }),
    )
    statusA = verifyPublic(
      await devA.service.handle(3, ++seq, {
        action: 'syncCopy',
        confirmed: true,
        revision: statusA.revision,
      }),
    )
    const recoveryCode = devA.state.copiedCodes[0]
    assert.ok(recoveryCode)

    const syncPrefs = {
      enabled: true,
      relayPush: false,
      settings: false,
      clientPrefs: false,
      layout: false,
      usage: false,
      terminal: false,
      collections: { botPersonas: true, memory: true },
    }
    statusA = verifyPublic(
      await devA.service.handle(3, ++seq, {
        action: 'syncConfigure',
        confirmed: true,
        revision: statusA.revision,
        preferences: syncPrefs,
      }),
    )
    assert.equal(statusA.state, 'ready', JSON.stringify(statusA))
    assert.equal(statusA.problem, undefined)
    assert.equal(statusA.workspace?.changes, undefined)

    // 2. Device B restores key and pulls remote backup + deferred Bot memory (0 local bots created).
    let statusB = verifyPublic(await devB.service.handle(3, ++seq, { action: 'syncStatus' }))
    statusB = verifyPublic(
      await devB.service.handle(3, ++seq, {
        action: 'syncRestore',
        confirmed: true,
        revision: statusB.revision,
        recoveryCode,
      }),
    )
    statusB = verifyPublic(
      await devB.service.handle(3, ++seq, {
        action: 'syncConfigure',
        confirmed: true,
        revision: statusB.revision,
        preferences: syncPrefs,
      }),
    )
    assert.equal(statusB.state, 'ready', JSON.stringify(statusB))
    assert.equal(statusB.problem, undefined)
    assert.equal(statusB.workspace?.changes, undefined)
    assert.equal(devB.state.bots.length, 0)
    assert.equal(devB.state.memories.length, 0)

    // 3. Device B takes over botOpsId passing a STALE fallback -> must prefer the synced backup + replay Bot memory + push claim.
    const putsBeforeBackupTakeover = vaultPuts
    const backupTakeover = verifyPublic(
      await devB.service.handle(3, ++seq, {
        action: 'takeoverBot',
        botId: botOpsId,
        fallback: makeRustFallback('Stale Fallback Name', 'stale'),
      }),
    )
    assert.equal(backupTakeover.action, 'takeoverBot')
    assert.equal(backupTakeover.botId, botOpsId)
    assert.equal(backupTakeover.source, 'backup')
    assert.equal(backupTakeover.synced, true)
    assert.equal(backupTakeover.sync?.state, 'ready')
    assert.equal(backupTakeover.sync?.hasKey, true)
    assert.ok(vaultPuts > putsBeforeBackupTakeover, 'takeover must push ownership claim to vault')
    assert.equal(devB.state.bots.length, 1)
    assert.equal(devB.state.bots[0].bot.name, 'Ops Coordinator')
    assert.equal(
      devB.state.bots[0].roleMarkdown,
      '# Ops Coordinator\nAuthoritative synced role from Studio Mac.',
    )
    assert.equal(devB.state.memories.length, 1)
    assert.equal(devB.state.memories[0].id, 'deploy-rule')

    // Device A reconnects and syncs -> its former copy receives relocatedTo pointing at Travel Laptop.
    statusA = verifyPublic(
      await devA.service.handle(3, ++seq, {
        action: 'syncNow',
        confirmed: true,
        revision: statusA.revision,
        extras: ['collections', 'collectionsOnly'],
      }),
    )
    if (statusA.problem === 'review') {
      statusA = verifyPublic(
        await devA.service.handle(3, ++seq, {
          action: 'syncReview',
          confirmed: true,
          revision: statusA.revision,
          choice: 'apply',
          index: 0,
        }),
      )
    }
    assert.equal(statusA.state, 'ready', JSON.stringify(statusA))
    assert.equal(devA.state.bots[0].bot.relocatedTo?.hostName, 'Travel Laptop')

    // 4. Has sync key, NO synced backup, WITH fallback -> instantiates locally with sanitized avatar & pushes claim.
    const putsBeforeFallbackTakeover = vaultPuts
    const fallbackTakeover = verifyPublic(
      await devB.service.handle(3, ++seq, {
        action: 'takeoverBot',
        botId: botFallbackId,
        fallback: makeRustFallback('Fallback Bot', 'fallback-bot'),
      }),
    )
    assert.equal(fallbackTakeover.action, 'takeoverBot')
    assert.equal(fallbackTakeover.botId, botFallbackId)
    assert.equal(fallbackTakeover.source, 'fallback')
    assert.equal(fallbackTakeover.synced, true)
    assert.ok(vaultPuts > putsBeforeFallbackTakeover)
    const createdFallback = devB.state.bots.find((b) => b.bot.id === botFallbackId)
    assert.ok(createdFallback)
    assert.equal(createdFallback.bot.name, 'Fallback Bot')
    assert.deepEqual(createdFallback.bot.avatar, {
      kind: 'preset',
      preset: 'fox',
      palette: 'fox',
    })

    // 5. Has sync key, NO synced backup, NO fallback -> observable `not_found` error.
    await assert.rejects(
      devB.service.handle(3, ++seq, {
        action: 'takeoverBot',
        botId: 'bot-missing99',
      }),
      { name: 'PreviewError', code: 'not_found' },
    )

    // 6. Post-takeover network failure still succeeds locally (`synced: false`) and records pendingUpload.
    failVaultWrites = true
    const offlineNetTakeover = verifyPublic(
      await devB.service.handle(3, ++seq, {
        action: 'takeoverBot',
        botId: botNetFailId,
        fallback: makeRustFallback('Net Fail Bot', 'net-fail'),
      }),
    )
    failVaultWrites = false
    assert.equal(offlineNetTakeover.action, 'takeoverBot')
    assert.equal(offlineNetTakeover.botId, botNetFailId)
    assert.equal(offlineNetTakeover.source, 'fallback')
    assert.equal(offlineNetTakeover.synced, false)
    assert.ok(devB.state.bots.some((b) => b.bot.id === botNetFailId))

    // 7. Cloud OFF / no sync key + WITH fallback -> direct local takeover without cloud (`synced: false`).
    const directFallback = verifyPublic(
      await devOffline.service.handle(3, ++seq, {
        action: 'takeoverBot',
        botId: botOfflineId,
        fallback: makeRustFallback('Offline Fallback Bot', 'offline-bot'),
      }),
    )
    assert.deepEqual(directFallback, {
      action: 'takeoverBot',
      botId: botOfflineId,
      source: 'fallback',
      synced: false,
    })
    assert.equal(devOffline.state.bots.length, 1)
    assert.equal(devOffline.state.bots[0].bot.id, botOfflineId)
    assert.equal(devOffline.state.bots[0].bot.name, 'Offline Fallback Bot')
    const directReq = devOffline.state.appliedRequests.at(-1)
    assert.equal(directReq.botUpserts[0].forceInstantiate, true)
    assert.equal(directReq.botUpserts[0].homeHostName, 'Offline PC')

    // 8. Cloud OFF / no sync key + NO fallback -> observable `not_found`.
    await assert.rejects(
      devOffline.service.handle(3, ++seq, {
        action: 'takeoverBot',
        botId: 'bot-nobackup1',
      }),
      { name: 'PreviewError', code: 'not_found' },
    )

    // 9. Host apply failure must fail visibly (`request_failed`) rather than faking success.
    devOffline.state.failNextBotApply = true
    await assert.rejects(
      devOffline.service.handle(3, ++seq, {
        action: 'takeoverBot',
        botId: botFailApplyId,
        fallback: makeRustFallback('Failing Apply Bot', 'failing-apply'),
      }),
      { name: 'PreviewError', code: 'request_failed' },
    )
    assert.ok(!devOffline.state.bots.some((b) => b.bot.id === botFailApplyId))

    // 10. Authorization & validation checks.
    await assert.rejects(
      devNoBridge.service.handle(3, ++seq, {
        action: 'takeoverBot',
        botId: botOfflineId,
        fallback: makeRustFallback('Blocked Bot', 'blocked-bot'),
      }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
    await assert.rejects(
      devOffline.service.handle(3, ++seq, {
        action: 'takeoverBot',
        botId: 'host-remote::bot-off12345',
        fallback: makeRustFallback('Scoped Id Bot', 'scoped-id'),
      }),
      { name: 'PreviewError', code: 'invalid_request' },
    )
  } finally {
    failVaultWrites = false
    await devA?.service.close().catch(() => {})
    await devB?.service.close().catch(() => {})
    await devOffline?.service.close().catch(() => {})
    await devNoBridge?.service.close().catch(() => {})
    await rm(root, { recursive: true, force: true })
  }
}

export async function verifyAccountParityAndTokenIsolation(deps) {
  const { AccountService, LiveConfigSync } = deps
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-account-parity-'))
  let service = null
  try {
    const profile = path.join(root, 'profile')
    await mkdir(path.join(profile, 'remote'), { recursive: true })
    const proxyTokenCanary = 'proxy-secret-token-canary-9988'
    await writeFile(
      path.join(profile, 'remote', 'account.json'),
      JSON.stringify({
        version: 1,
        profile: {
          id: 'acct-parity',
          email: 'parity@example.test',
          name: 'Parity',
          avatarUrl: null,
        },
        subscription: 'active',
        token: proxyTokenCanary + '-refresh',
        encrypted: false,
        plainText: true,
      }),
      'utf8',
    )

    let hideAccount = true
    let mode = 'ok'
    const privacyListeners = new Set()
    const appliedTakeoverRequests = []
    const emitted = []
    const runtime = {
      profile,
      hostId: async () => 'host-local-99',
      agentsReady: async () => {},
      settings: {
        snapshot: () => ({
          general: { language: 'en' },
          appearance: { theme: 'light', thisComputerName: 'Parity Mac' },
          privacy: { hideAccount },
          remote: { ownRelays: [], relayOrder: [] },
          marketplace: { disabledBuiltinSkills: [], skills: [], mcp: [] },
          mcp: { kettu: { off: false, disabledGroups: [], disabledTools: [] } },
        }),
        readTrustedSnapshot: async () => ({
          general: { language: 'en' },
          appearance: { theme: 'light', thisComputerName: 'Parity Mac' },
          privacy: { hideAccount },
          remote: { ownRelays: [], relayOrder: [] },
          marketplace: { disabledBuiltinSkills: [], skills: [], mcp: [] },
          mcp: { kettu: { off: false, disabledGroups: [], disabledTools: [] } },
        }),
        onPrivacyChange(listener) {
          privacyListeners.add(listener)
          return () => privacyListeners.delete(listener)
        },
        applyExternalPatch: async () => ({}),
      },
      configSync: {
        readSnapshot: async () => ({
          unavailableScopes: [],
          botPersonas: [],
          memories: [],
          deletedMemories: [],
          plugins: [],
          customSkills: [],
          routines: [],
          modelProviders: [],
          projectMetas: [],
          pluginWorkflowIds: [],
        }),
        applyChanges: async (req) => {
          appliedTakeoverRequests.push(req)
          return {
            warnings: [],
            outcomes: {
              botUpserts: (req.botUpserts ?? []).map(() => ({ status: 'applied' })),
            },
          }
        },
        readThemeAvailability: async () => ({ installed: [] }),
      },
    }
    const ctx = {
      profile,
      port: { request: async () => ({ agents: [] }) },
      locale: () => 'en',
      cloud: () => true,
      emit: (_id, data) => emitted.push(data),
    }

    class ProxySecurityFixture extends AccountService {
      async openBrowser() {
        throw new Error('openBrowser must not be called in isolated test')
      }
      async request(url) {
        const pathname = new URL(url).pathname
        if (pathname === '/api/oauth/token') {
          if (mode === 'redirect') {
            return new Response(null, {
              status: 302,
              headers: { location: 'https://evil.example/steal?token=' + proxyTokenCanary },
            })
          }
          return new Response(
            JSON.stringify({
              access_token: proxyTokenCanary + '-access',
              refresh_token: proxyTokenCanary + '-refresh-2',
              expires_in: 3600,
            }),
            { status: 200, headers: { 'content-type': 'application/json' } },
          )
        }
        if (pathname === '/api/v1/relay/token') {
          if (mode === 'relay-redirect') {
            return new Response(null, {
              status: 302,
              headers: { location: 'https://evil.example/relay?token=' + proxyTokenCanary },
            })
          }
          if (mode === 'malformed-token') {
            return new Response(
              JSON.stringify({
                token: `${proxyTokenCanary}\nInjected-Header: 1`,
                expiresAt: Date.now() + 60_000,
              }),
              { status: 200, headers: { 'content-type': 'application/json' } },
            )
          }
          if (mode === 'oversized-token') {
            return new Response(
              JSON.stringify({
                token: 'x'.repeat(5000),
                expiresAt: Date.now() + 60_000,
              }),
              { status: 200, headers: { 'content-type': 'application/json' } },
            )
          }
          return new Response(
            JSON.stringify({
              token: proxyTokenCanary + '-relay',
              expiresAt: Date.now() + 60_000,
              relayGroups: ['official'],
            }),
            { status: 200, headers: { 'content-type': 'application/json' } },
          )
        }
        return new Response(JSON.stringify({ error: `leak ${proxyTokenCanary}` }), {
          status: 500,
          headers: { 'content-type': 'application/json' },
        })
      }
      async createSync(syncDeps) {
        return new LiveConfigSync({
          ...syncDeps,
          cipher: {
            plainText: () => false,
            available: async () => false,
            encrypt: async () => {
              throw new Error('unavailable')
            },
            decrypt: async () => {
              throw new Error('unavailable')
            },
          },
        })
      }
    }

    service = new ProxySecurityFixture(ctx, runtime)

    // 1. privacy.hideAccount is projected onto account snapshot and pushed in real time.
    const hiddenSnap = await service.handle(1, 1, { action: 'status' })
    assert.equal(hiddenSnap.hideAccount, true)
    assert.ok(!JSON.stringify(hiddenSnap).includes(proxyTokenCanary))
    const emittedBeforePrivacy = emitted.length
    hideAccount = false
    for (const fn of privacyListeners) fn(false)
    assert.equal(emitted.length, emittedBeforePrivacy + 1)
    assert.equal(emitted.at(-1).hideAccount, false)
    assert.ok(!JSON.stringify(emitted.at(-1)).includes(proxyTokenCanary))
    const visibleSnap = await service.handle(1, 2, { action: 'status' })
    assert.equal(visibleSnap.hideAccount, false)
    assert.ok(!JSON.stringify(visibleSnap).includes(proxyTokenCanary))

    // 2. Wire actions can never retrieve relay/access tokens directly.
    for (const badAction of ['relayGrant', 'relayToken', 'botAccountToken', 'withAccessToken']) {
      await assert.rejects(service.handle(1, 3, { action: badAction }), {
        name: 'PreviewError',
        code: 'invalid_request',
      })
    }

    // 3. Remote proxy 3xx redirects on both token refresh and relay token endpoints are
    //    rejected immediately without signing out or leaking Location/token headers.
    mode = 'redirect'
    await assert.rejects(
      () => service.relayGrant(),
      (err) => {
        assert.equal(err.code, 'request_failed')
        assert.ok(!String(err.message).includes(proxyTokenCanary))
        return true
      },
    )
    mode = 'relay-redirect'
    await assert.rejects(
      () => service.relayGrant(),
      (err) => {
        assert.equal(err.code, 'request_failed')
        assert.ok(!String(err.message).includes(proxyTokenCanary))
        return true
      },
    )

    // 4. Malformed (whitespace/CRLF) and oversized proxy relay tokens are rejected without leaking.
    mode = 'malformed-token'
    await assert.rejects(
      () => service.relayGrant(),
      (err) => {
        assert.equal(err.code, 'request_failed')
        assert.ok(!String(err.message).includes(proxyTokenCanary))
        return true
      },
    )
    mode = 'oversized-token'
    await assert.rejects(() => service.relayGrant(), {
      name: 'PreviewError',
      code: 'request_failed',
    })

    // 5. Valid relayGrant stays host-internal and never enters emitted wire snapshots.
    mode = 'ok'
    const grant = await service.relayGrant()
    assert.equal(grant.token, proxyTokenCanary + '-relay')
    assert.ok(!JSON.stringify(emitted).includes(proxyTokenCanary))

    // 6. AccountRuntime.hostId + hostName flow through to LiveConfigSync.takeoverBot.
    const takeoverRes = await service.handle(1, 10, {
      action: 'takeoverBot',
      botId: 'bot-hostid1',
      fallback: {
        name: 'HostId Bot',
        handle: 'hostid-bot',
        description: 'Verify hostId wiring',
        avatar: { kind: 'preset', preset: 'fox' },
        agentId: 'codex',
        model: null,
        effort: null,
        roleMarkdown: '# HostId',
      },
    })
    assert.equal(takeoverRes.action, 'takeoverBot')
    assert.equal(takeoverRes.botId, 'bot-hostid1')
    assert.equal(appliedTakeoverRequests.length, 1)
    assert.equal(appliedTakeoverRequests[0].botUpserts[0].homeHostId, 'host-local-99')
    assert.equal(appliedTakeoverRequests[0].botUpserts[0].homeHostName, 'Parity Mac')
    assert.ok(!JSON.stringify(takeoverRes).includes(proxyTokenCanary))
  } finally {
    await service?.close().catch(() => {})
    await rm(root, { recursive: true, force: true })
  }
}

async function verifyBetaAccess({ AccountService }) {
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-account-beta-test-'))
  const profile = path.join(root, 'Kettu GPUI Dev')
  const remote = path.join(profile, 'remote')
  let cloud = true
  let tokenCounter = 0
  let force401Once = true
  const betaRequests = []
  let betaResponseMode = 'ok'
  let service
  try {
    await mkdir(remote, { recursive: true })
    await writeFile(
      path.join(remote, 'account.json'),
      JSON.stringify({
        version: 1,
        profile: {
          id: 'acct-beta-1',
          email: 'beta@example.test',
          name: 'Beta Tester',
          avatarUrl: null,
        },
        subscription: 'active',
        token: 'beta-refresh-initial',
        encrypted: false,
        plainText: true,
      }),
      'utf8',
    )
    const ctx = {
      profile,
      locale: () => 'en',
      cloud: () => cloud,
      emit: () => {},
      port: { request: async () => ({ agents: [] }) },
    }
    class BetaAccessFixture extends AccountService {
      async openBrowser() {
        throw new Error('openBrowser must not be called in isolated test')
      }
      async request(url, init = {}) {
        const parsed = new URL(url)
        if (parsed.pathname === '/api/oauth/token') {
          tokenCounter += 1
          return new Response(
            JSON.stringify({
              access_token: `beta-access-${tokenCounter}`,
              refresh_token: `beta-refresh-${tokenCounter}`,
              expires_in: 3600,
            }),
            { status: 200, headers: { 'content-type': 'application/json' } },
          )
        }
        if (parsed.pathname === '/api/v1/beta/status') {
          betaRequests.push({
            method: init.method,
            url: String(url),
            auth: init.headers?.authorization,
          })
          if (force401Once) {
            force401Once = false
            return new Response(JSON.stringify({ error: 'invalid_token', message: 'Expired' }), {
              status: 401,
              headers: { 'content-type': 'application/json' },
            })
          }
          if (betaResponseMode === '404') {
            return new Response(JSON.stringify({ error: 'not_found', message: 'Not tracked' }), {
              status: 404,
              headers: { 'content-type': 'application/json' },
            })
          }
          return new Response(
            JSON.stringify({
              version: '0.1.5-beta.1',
              isActiveBeta: true,
              gateStatus: 'testing',
              minActiveMinutes: 10,
              summary: {
                approves: 2,
                blocks: 0,
                totalVoters: 2,
                approvalRate: 1,
                minVoters: 5,
                minApprovalRate: 0.8,
                gateMet: false,
              },
              rewards: {
                approveAccuratePoints: 2,
                blockAccuratePoints: 3,
                wrongConsolationPoints: 1,
                settleObserveHours: 24,
              },
              myVote: null,
            }),
            { status: 200, headers: { 'content-type': 'application/json' } },
          )
        }
        if (parsed.pathname === '/api/v1/beta/vote') {
          betaRequests.push({
            method: init.method,
            url: String(url),
            auth: init.headers?.authorization,
            body: JSON.parse(String(init.body ?? '{}')),
          })
          return new Response(
            JSON.stringify({
              version: '0.1.5-beta.1',
              isActiveBeta: true,
              gateStatus: 'testing',
              minActiveMinutes: 10,
              summary: {
                approves: 3,
                blocks: 0,
                totalVoters: 3,
                approvalRate: 1,
                minVoters: 5,
                minApprovalRate: 0.8,
                gateMet: false,
              },
              rewards: {
                approveAccuratePoints: 2,
                blockAccuratePoints: 3,
                wrongConsolationPoints: 1,
                settleObserveHours: 24,
              },
              myVote: {
                verdict: 'approve',
                reason: null,
                reportId: null,
                activeMinutes: 12,
                updatedAt: '2026-04-04T00:00:00Z',
                settlementStatus: 'pending',
                settledPoints: null,
              },
            }),
            { status: 200, headers: { 'content-type': 'application/json' } },
          )
        }
        throw new Error(`Unexpected beta test URL: ${url}`)
      }
    }
    service = new BetaAccessFixture(
      ctx,
      {
        profile,
        settings: {
          snapshot: () => ({
            cloud: { enabled: cloud },
            proxy: { mode: 'environment' },
            remote: { name: 'Test', relayPreference: 'auto' },
          }),
          onCloudDisable: () => () => {},
          onCloudChange: () => () => {},
        },
        agentsReady: async () => {},
      },
      undefined,
    )
    const access = service.betaAccess()
    assert.equal(await access.ensureSignedIn(), true)
    assert.equal(access.isSignedIn(), true)

    // 401 triggers single access-token refresh and succeeds.
    const status = await access.fetchStatus('0.1.5-beta.1')
    assert.equal(status.gateStatus, 'testing')
    assert.equal(tokenCounter, 2)
    assert.equal(betaRequests.length, 2)
    assert.equal(betaRequests[0].method, 'GET')
    assert.equal(betaRequests[1].auth, 'Bearer beta-access-2')

    // 404 propagates AccountServiceError with status 404 so DesktopUpdates stays silent.
    betaResponseMode = '404'
    await assert.rejects(
      () => access.fetchStatus('0.1.5-beta.1'),
      (err) => err?.status === 404,
    )

    // POST /api/v1/beta/vote forwards sanitized payload with Bearer token.
    betaResponseMode = 'ok'
    const voted = await access.submitVote({
      version: '0.1.5-beta.1',
      verdict: 'approve',
      os: 'win32',
      arch: 'x64',
      activeMinutes: 12,
      reason: null,
      reportId: null,
    })
    assert.equal(voted.myVote?.verdict, 'approve')
    assert.equal(betaRequests.at(-1).method, 'POST')
    assert.equal(betaRequests.at(-1).body.activeMinutes, 12)

    // Disabling Cloud (Local mode) immediately refuses further beta calls without network I/O.
    cloud = false
    const beforeLocal = betaRequests.length
    assert.equal(access.isSignedIn(), false)
    assert.equal(await access.ensureSignedIn(), false)
    await assert.rejects(() => access.fetchStatus('0.1.5-beta.1'))
    assert.equal(betaRequests.length, beforeLocal)
  } finally {
    await service?.close().catch(() => {})
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const { pathToFileURL } = await import('node:url')
  const barrelDir = await mkdtemp(path.join(tmpdir(), 'kettu-account-barrel-'))
  const barrelPath = path.join(barrelDir, 'entry.mjs')
  const toUrl = (rel) => JSON.stringify(pathToFileURL(path.resolve(import.meta.dirname, rel)).href)
  try {
    await writeFile(
      barrelPath,
      [
        `export { AccountService } from ${toUrl('live-account.ts')}`,
        `export { installNetwork } from ${toUrl('../../../src/agent-host/network.ts')}`,
        `export { LiveConfigSync } from ${toUrl('live-config-sync.ts')}`,
        `export { LivePluginRemote } from ${toUrl('live-plugin-remote.ts')}`,
        `export { PluginSyncBackendDispatcher } from ${toUrl('../../../src/agent-host/plugin-runtime/sync-backend.ts')}`,
        `export { PluginManager } from ${toUrl('../../../src/plugin-host/plugins.ts')}`,
        `export { loadEngine } from ${toUrl('../../../src/plugin-host/engine.ts')}`,
        `export { HOST_FUNCTIONS } from ${toUrl('../../../src/plugin-host/host-functions.ts')}`,
        `export { pluginSyncBackendId, syncBackendTrigger } from ${toUrl('../../../src/shared/plugin-sync.ts')}`,
      ].join('\n'),
      'utf8',
    )
    const { module: deps } = await runnerImport(barrelPath, {
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyMarketNetwork(deps)
    await verifyLiveAccount(deps.AccountService, deps.LiveConfigSync)
    await verifyRealPluginSync(deps)
    await verifyBotTakeover(deps)
    await verifyAccountParityAndTokenIsolation(deps)
    await verifyBetaAccess(deps)
  } finally {
    await rm(barrelDir, { recursive: true, force: true })
  }
  console.log('Live account checks passed.')
}
