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
  const start = () => {
    const service = new Fixture(ctx)
    instances.push(service)
    return service
  }
  let service = start()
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
      { action: 'submitReport', bundle: hidden },
      { action: 'withToken' },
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
    const first = await send('status')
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
    service = start()
    cloud = false
    requests.length = 0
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
    assert.equal(requests.length, 0)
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
  } finally {
    for (const instance of instances) await instance.close()
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const runnerOpts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module }, { module: syncModule }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-account.ts'), runnerOpts),
    runnerImport(path.join(import.meta.dirname, 'live-config-sync.ts'), runnerOpts),
  ])
  await verifyLiveAccount(module.AccountService, syncModule.LiveConfigSync)
  console.log('Live account checks passed.')
}
