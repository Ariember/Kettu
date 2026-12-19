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

export async function verifyLiveAccount(AccountService) {
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-account-test-'))
  const profile = path.join(root, 'Kettu GPUI Dev')
  const remote = path.join(profile, 'remote')
  const file = path.join(remote, 'account.json')
  const frames = []
  const calls = []
  const opened = []
  const requests = []
  const instances = []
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
      if (pathname === '/api/v1/me') {
        return Response.json({
          account: { id: hidden, email: 'dev@example.test', name: 'Dev', avatarUrl: hidden },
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
      { action: 'status', profile: hidden },
      { action: 'sign-in', url: hidden },
      { action: 'sign-out', token: hidden },
      { action: 'manage', url: hidden },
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
    await assert.rejects(send('sign-in'), restricted)
    await assert.rejects(send('sign-out'), restricted)
    await assert.rejects(send('manage'), restricted)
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

    // Cloud off hides relayAccountId immediately and rejects relayGrant without network.
    cloud = false
    requests.length = 0
    assert.equal(service.relayAccountId(), null)
    await assert.rejects(() => service.relayGrant(), restricted)
    assert.equal(requests.length, 0)
    cloud = true

    // Community-only, expired, unsupported, and unauthorized responses map to safe PreviewError codes.
    relayMode = 'community-only'
    await assert.rejects(() => service.relayGrant(), restricted)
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
  } finally {
    for (const instance of instances) await instance.close()
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-account.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveAccount(module.AccountService)
  console.log('Live account checks passed.')
}
