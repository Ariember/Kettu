import { chmod, mkdir, mkdtemp, readdir, readFile, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ExternalConnectState } from '@shared/external-bots'
import type { AgentId } from '@shared/thread'
import type { HostedContext, HostedSpawn } from '../driver'
import { ExternalAccounts, newExternalAgentId, type ExternalAccountsDeps } from './accounts'
import { ExternalConnecting } from './connecting'
import type { CodexSignIn } from './dots/sign-in'
import { ExternalError, type ExternalClient } from './types'

const INFO = { id: 'acc-1', name: 'Ada', email: 'ada@example.com' }

let root: string

beforeEach(async () => {
  root = await mkdtemp(path.join(tmpdir(), 'kettu-external-'))
})

afterEach(async () => {
  await chmod(path.join(root, 'accounts.json'), 0o600).catch(() => {})
  await rm(root, { recursive: true, force: true, maxRetries: 3 })
})

function start(overrides: Partial<ExternalAccountsDeps> = {}) {
  const secrets = new Map<string, Record<string, string>>()
  const listed: AgentId[] = []
  const logs: { level: 'info' | 'warn'; message: string }[] = []
  const stop = vi.fn(async () => {})
  const accounts = new ExternalAccounts({
    root,
    platform: 'darwin',
    arch: 'arm64',
    agents: {
      addExternalAgent: (agentId: AgentId) => void listed.push(agentId),
      removeExternalAgent: async () => {},
      ensureReady: async () => {},
      sessionsChanged: () => {},
      stop,
    },
    bots: { receives: () => false, changed: () => {} },
    secrets: {
      loaded: () => true,
      get: (id: string) => secrets.get(id) ?? null,
      set: async (id: string, values: Record<string, string> | null) =>
        void (values ? secrets.set(id, values) : secrets.delete(id)),
    },
    log: (level: 'info' | 'warn', message: string) => logs.push({ level, message }),
    ...overrides,
  } as unknown as ExternalAccountsDeps)
  return { accounts, secrets, listed, logs, stop }
}

function errno(code: string, message: string): NodeJS.ErrnoException {
  const error = new Error(message) as NodeJS.ErrnoException
  error.code = code
  return error
}

async function written(folder: string): Promise<string> {
  const names = await readdir(folder, { recursive: true })
  const texts = names.map(async (name) => {
    const file = path.join(folder, name)
    return (await stat(file)).isFile() ? readFile(file, 'utf8') : ''
  })
  return (await Promise.all(texts)).join('\n')
}

describe('ExternalAccounts', () => {
  it.each(['muse', 'dots'] as const)(
    'keeps the previous %s sign-in when the new folder is invalid or its move fails',
    async (provider) => {
      const { accounts, stop } = start()
      const sign = provider === 'dots' ? { ownCodex: true as const } : {}
      const account = await accounts.keep(newExternalAgentId(provider), INFO, sign)
      const from = newExternalAgentId(provider)
      const part = provider === 'dots' ? 'codex' : 'config'
      const previous = path.join(accounts.folder(account.agentId), part)
      const staged = path.join(accounts.folder(from), part)
      await mkdir(previous, { recursive: true })
      await writeFile(path.join(previous, 'session'), 'old')
      await mkdir(staged, { recursive: true })
      const renew = () => accounts.renew(account, from, { ...INFO, name: 'New' }, sign)
      await expect(renew()).rejects.toMatchObject({ kind: 'signed_out' })
      expect(stop).not.toHaveBeenCalled()
      expect(await readFile(path.join(previous, 'session'), 'utf8')).toBe('old')

      await writeFile(path.join(staged, 'session'), 'new')
      stop.mockImplementationOnce(() => rm(staged, { recursive: true }))
      await expect(renew()).rejects.toMatchObject({ code: 'ENOENT' })
      await rm(accounts.folder(from), { recursive: true, force: true })
      expect(await readFile(path.join(previous, 'session'), 'utf8')).toBe('old')
      expect(accounts.get(account.agentId)).toEqual(account)

      await mkdir(staged, { recursive: true })
      await writeFile(path.join(staged, 'session'), 'new')
      await renew()
      expect(await readFile(path.join(previous, 'session'), 'utf8')).toBe('new')
      expect(await readdir(accounts.folder(account.agentId))).toEqual([part])
      expect(accounts.get(account.agentId)?.name).toBe('New')
    },
  )

  it.each([false, true])(
    'checks the dots conversation before saving (independent: %s)',
    async (own) => {
      const { accounts } = start({ codex: async () => ({ program: 'codex', env: {} }) })
      vi.spyOn(accounts, 'signingIn').mockImplementation(async (_, run) => run({} as HostedContext))
      const url = 'https://auth.openai.com/login'
      const signIn = vi.fn(async (open: (url: string) => void) => open(url))
      const account = async () => {
        if (own) throw new ExternalError('signed_out', 'Not signed in')
        return INFO
      }
      const codex = vi.spyOn(accounts, 'codexSignIn').mockReturnValue({
        account,
        signIn,
        close: vi.fn(),
      } as unknown as CodexSignIn)
      const read = vi.fn(async () => {
        expect(accounts.find('dots', INFO.id)).toBeNull()
        return { messages: [], working: false, asks: [] }
      })
      const client = vi.spyOn(accounts, 'client').mockReturnValue({
        account: async () => INFO,
        read,
        close: vi.fn(),
      } as unknown as ExternalClient)
      const events: ExternalConnectState[] = []
      const connecting = new ExternalConnecting(
        accounts,
        { create: async () => 'bot-1', botOf: () => null, accountOf: () => null, renewed: vi.fn() },
        (state) => events.push(state),
        vi.fn(),
      )
      await expect(connecting.options('dots')).resolves.toEqual({
        dots: own
          ? { codex: 'signed_out', email: null }
          : { codex: 'signed_in', email: INFO.email },
      })
      expect(codex.mock.calls[0]![0].ownCodex).toBeUndefined()
      const { connectId } = connecting.start(
        own ? { provider: 'dots', ownSignIn: true } : { provider: 'dots' },
      )
      await vi.waitFor(() => expect(connecting.hasActiveSignIn).toBe(false))
      expect(events).toEqual([
        ...(own ? [{ connectId, phase: 'waiting', url }] : []),
        { connectId, phase: 'checking' },
        { connectId, phase: 'connected', botId: 'bot-1' },
      ])
      expect(signIn).toHaveBeenCalledTimes(own ? 1 : 0)
      expect(codex.mock.calls.at(-1)![0].ownCodex).toBe(own || undefined)
      expect(client.mock.calls[0]![0].ownCodex).toBe(own || undefined)
      expect(read).toHaveBeenCalledExactlyOnceWith('main', 1)
      expect(accounts.find('dots', INFO.id)?.ownCodex).toBe(own || undefined)
    },
  )

  it('reuses the local Codex environment unless dots requests an independent sign-in', async () => {
    const env = {
      CodeX_Home: 'private-folder',
      CODEX_ACCESS_TOKEN: 'local-token',
      codex_access_token: 'another-local-token',
      Codex_Api_Key: 'local-key',
      openai_api_key: 'local-key',
      PATH: 'local-path',
    }
    const { accounts } = start({
      platform: 'win32',
      codex: async () => ({ program: 'codex.cmd', env }),
    })
    const agentId = newExternalAgentId('dots')
    const spawn = vi.fn<HostedSpawn>(() => {
      throw new Error('No subprocess in this test')
    })
    for (const account of [{ agentId }, { agentId, ownCodex: true as const }]) {
      const signIn = accounts.codexSignIn(account, spawn)
      await expect(signIn.account()).rejects.toMatchObject({ kind: 'unreachable' })
      signIn.close()
    }
    expect(spawn.mock.calls[0]![0]).toMatchObject({
      command: 'codex.cmd',
      args: ['app-server', '--listen', 'stdio://'],
      env,
    })
    expect(spawn.mock.calls[1]![0].env).toEqual({
      PATH: env.PATH,
      CODEX_HOME: path.join(accounts.folder(agentId), 'codex'),
    })
    expect(env.CodeX_Home).toBe('private-folder')
    expect(env.CODEX_ACCESS_TOKEN).toBe('local-token')
  })

  it('keeps a key in the key store and never in its files', async () => {
    const { accounts, secrets } = start()
    const agentId = newExternalAgentId('cue')
    const { secret } = await accounts.keep(agentId, INFO, { apiKey: 'key-1' })
    expect(secrets.get(secret!)).toEqual({ apiKey: 'key-1' })
    const text = await written(root)
    expect(text).toContain('acc-1')
    expect(text).not.toContain('key-1')
    await accounts.remove(agentId)
    expect(secrets.size).toBe(0)
    expect(await written(root)).not.toContain('acc-1')
  })

  it('lists the accounts again after a restart, and none it cannot place', async () => {
    const agentId = newExternalAgentId('muse')
    await start().accounts.keep(agentId, INFO, {})
    const file = path.join(root, 'accounts.json')
    const saved = JSON.parse(await readFile(file, 'utf8')) as { accounts: object[] }
    saved.accounts.push(
      { agentId: 'claude-code', accountId: 'x' },
      { agentId: 'external~other-1', accountId: 'x' },
      { agentId: 'external~cue-0123456789ab' },
    )
    await writeFile(file, JSON.stringify(saved))
    const { accounts, listed } = start()
    await accounts.load()
    expect(listed).toEqual([agentId])
    expect(accounts.find('muse', 'acc-1')?.agentId).toBe(agentId)
    expect(accounts.find('cue', 'acc-1')).toBeNull()
  })

  it('gives every account a folder of its own inside its root', () => {
    const { accounts } = start()
    const folders = [1, 2].map(() => accounts.folder(newExternalAgentId('muse')))
    expect(new Set(folders).size).toBe(2)
    for (const folder of folders) expect(path.dirname(folder)).toBe(root)
  })

  it('initializes an empty table on ENOENT and allows subsequent saves (#12903)', async () => {
    const { accounts, logs } = start()
    await accounts.load()
    expect(logs).toEqual([])
    expect(await readdir(root)).toEqual([])

    const agentId = newExternalAgentId('cue')
    await accounts.keep(agentId, INFO, { apiKey: 'key-enoent' })
    const saved = JSON.parse(await readFile(path.join(root, 'accounts.json'), 'utf8')) as {
      version: number
      accounts: { agentId: string }[]
    }
    expect(saved.version).toBe(1)
    expect(saved.accounts.map((a) => a.agentId)).toEqual([agentId])
  })

  it('preserves accounts.json and blocks saves on non-ENOENT read errors (#12903)', async () => {
    const existingId = newExternalAgentId('cue')
    const initial = start()
    await initial.accounts.keep(existingId, INFO, { apiKey: 'keep-secret' })
    const file = path.join(root, 'accounts.json')
    const original = await readFile(file, 'utf8')

    let failWith: NodeJS.ErrnoException | null = errno('EBUSY', 'resource busy or locked')
    const { accounts, secrets, logs } = start({
      readAccountsFile: async (target) => {
        if (failWith) throw failWith
        return readFile(target, 'utf8')
      },
    })

    await accounts.load()
    expect(accounts.has(existingId)).toBe(false)
    expect(logs.some((entry) => entry.level === 'warn')).toBe(true)

    const anotherId = newExternalAgentId('cue')
    await expect(
      accounts.keep(anotherId, { ...INFO, id: 'acc-2' }, { apiKey: 'k2' }),
    ).rejects.toThrow(/saving is blocked/)
    await expect(accounts.remove(existingId)).rejects.toThrow(/saving is blocked/)
    await expect(
      accounts.renew(
        {
          agentId: existingId,
          provider: 'cue',
          accountId: INFO.id,
          name: INFO.name,
          email: INFO.email,
        },
        anotherId,
        INFO,
        { apiKey: 'k3' },
      ),
    ).rejects.toThrow(/saving is blocked/)

    expect(accounts.has(anotherId)).toBe(false)
    expect(secrets.size).toBe(0)
    expect(await readFile(file, 'utf8')).toBe(original)
    expect((await readdir(root)).filter((name) => name.includes('.corrupt-'))).toEqual([])

    // Once the transient I/O error clears, a fresh load recovers accounts and unblocks saves.
    failWith = null
    await accounts.load()
    expect(accounts.has(existingId)).toBe(true)
    await accounts.keep(anotherId, { ...INFO, id: 'acc-2' }, { apiKey: 'k2' })
    const updated = JSON.parse(await readFile(file, 'utf8')) as {
      accounts: { agentId: string }[]
    }
    expect(updated.accounts.map((a) => a.agentId).sort()).toEqual([existingId, anotherId].sort())
  })

  it('blocks saves on real filesystem EISDIR and unreadable accounts.json permissions (#12903)', async () => {
    const file = path.join(root, 'accounts.json')
    await mkdir(file)
    const dirCase = start()
    await dirCase.accounts.load()
    expect(dirCase.logs.some((entry) => entry.level === 'warn')).toBe(true)
    await expect(dirCase.accounts.keep(newExternalAgentId('cue'), INFO, {})).rejects.toThrow(
      /saving is blocked/,
    )
    expect((await stat(file)).isDirectory()).toBe(true)

    if (process.platform !== 'win32' && process.getuid?.() !== 0) {
      await rm(file, { recursive: true, force: true })
      const saved = JSON.stringify({
        version: 1,
        accounts: [{ agentId: newExternalAgentId('muse'), accountId: 'acc-locked' }],
      })
      await writeFile(file, saved, 'utf8')
      await chmod(file, 0o000)

      const lockedCase = start()
      await lockedCase.accounts.load()
      await expect(lockedCase.accounts.keep(newExternalAgentId('muse'), INFO, {})).rejects.toThrow(
        /saving is blocked/,
      )

      await chmod(file, 0o600)
      expect(await readFile(file, 'utf8')).toBe(saved)
    }
  })

  it.each([
    ['truncated JSON', '{"version":1,"accounts":[{"agentId":"external~cue-1"'],
    ['JSON array', '[]'],
    ['JSON null', 'null'],
    ['missing accounts array', '{"version":1}'],
  ])(
    'backs up corrupt accounts.json (%s), keeps the original, and blocks overwrites (#12903)',
    async (_label, content) => {
      const file = path.join(root, 'accounts.json')
      await writeFile(file, content, 'utf8')
      const fixedNow = Date.UTC(2026, 11, 28, 1, 2, 3)

      const first = start({ now: () => fixedNow })
      await first.accounts.load()
      expect(first.logs.some((entry) => entry.level === 'warn')).toBe(true)

      const backups = (await readdir(root)).filter((name) =>
        name.startsWith('accounts.json.corrupt-'),
      )
      expect(backups).toHaveLength(1)
      expect(await readFile(path.join(root, backups[0]!), 'utf8')).toBe(content)
      expect(await readFile(file, 'utf8')).toBe(content)

      const newId = newExternalAgentId('cue')
      await expect(first.accounts.keep(newId, INFO, { apiKey: 'secret-1' })).rejects.toThrow(
        /saving is blocked/,
      )
      await expect(first.accounts.remove(newId)).rejects.toThrow(/saving is blocked/)
      expect(first.secrets.size).toBe(0)
      expect(await readFile(file, 'utf8')).toBe(content)

      // A restart with the same corrupt bytes reuses the existing backup without creating duplicates.
      const second = start({ now: () => fixedNow + 5000 })
      await second.accounts.load()
      const backupsAfterRestart = (await readdir(root)).filter((name) =>
        name.startsWith('accounts.json.corrupt-'),
      )
      expect(backupsAfterRestart).toEqual(backups)
      await expect(second.accounts.keep(newId, INFO, {})).rejects.toThrow(/saving is blocked/)
      expect(await readFile(file, 'utf8')).toBe(content)
    },
  )

  it('preserves accounts.json and blocks saves when version is newer than supported (#12903)', async () => {
    const file = path.join(root, 'accounts.json')
    const future = JSON.stringify({ version: 99, accounts: [] })
    await writeFile(file, future, 'utf8')

    const { accounts, logs } = start()
    await accounts.load()
    expect(
      logs.some((entry) => entry.level === 'warn' && entry.message.includes('version 99')),
    ).toBe(true)
    await expect(accounts.keep(newExternalAgentId('muse'), INFO, {})).rejects.toThrow(
      /saving is blocked/,
    )
    expect(await readFile(file, 'utf8')).toBe(future)
    expect((await readdir(root)).filter((name) => name.includes('.corrupt-'))).toEqual([])
  })
})
