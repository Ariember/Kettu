import { createHash } from 'node:crypto'
import { lstat, mkdir, mkdtemp, rm, stat, symlink, utimes, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import type { Exec, ExecResult } from './exec'
import { createRepositorySummaries } from './repositories'
import { createRepoCache, fileSignature, readCachedConfig, readStatus } from './status'

const OID_1 = '1'.repeat(40)
const tempDirs: string[] = []

function ok(stdout = ''): ExecResult {
  return { code: 0, stdout, stderr: '', failure: null, message: '' }
}

async function makeTempDir(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'kettu-git-metadata-'))
  tempDirs.push(dir)
  return dir
}

async function trySymlink(target: string, path: string): Promise<boolean> {
  try {
    await symlink(target, path)
    return true
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code
    if (process.platform === 'win32' && (code === 'EPERM' || code === 'EACCES')) {
      return false
    }
    throw error
  }
}

afterEach(async () => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!
    await rm(dir, { recursive: true, force: true })
  }
})

describe('native git metadata batching', () => {
  it('matches Node stat for fileSignature on files, symlinks, and negative mtime', async () => {
    const dir = await makeTempDir()
    const target = join(dir, 'target.txt')
    await writeFile(target, 'hello world')

    const targetInfo = await stat(target)
    expect(await fileSignature(target)).toBe(`${targetInfo.mtimeMs}:${targetInfo.size}`)
    expect(await fileSignature(join(dir, 'missing.txt'))).toBe('missing')

    const link = join(dir, 'link.txt')
    const broken = join(dir, 'broken.txt')
    if ((await trySymlink(target, link)) && (await trySymlink(join(dir, 'gone'), broken))) {
      expect(await fileSignature(link)).toBe(`${targetInfo.mtimeMs}:${targetInfo.size}`)
      expect(await fileSignature(broken)).toBe('missing')
    }

    const oldFile = join(dir, 'pre-epoch.txt')
    await writeFile(oldFile, 'old')
    let setNegative = false
    try {
      await utimes(oldFile, -1, -0.75)
      setNegative = true
    } catch {
      // Some filesystems disallow pre-1970 timestamps.
    }
    if (setNegative) {
      const oldInfo = await stat(oldFile)
      if (oldInfo.mtimeMs < 0) {
        expect(await fileSignature(oldFile)).toBe(`${oldInfo.mtimeMs}:${oldInfo.size}`)
      }
    }
  })

  it('matches Node lstat SHA-1 fingerprint on files, symlinks, and missing paths', async () => {
    const root = await makeTempDir()
    const gitDir = join(root, '.git')
    await mkdir(join(root, 'src'), { recursive: true })
    await mkdir(gitDir, { recursive: true })
    await writeFile(join(gitDir, 'HEAD'), 'ref: refs/heads/main\n')
    await writeFile(join(root, 'a.txt'), 'alpha')
    await writeFile(join(root, 'src', 'nested file.ts'), 'export const n = 42\n')

    const relPaths = ['a.txt', 'src/nested file.ts', 'deleted.txt']
    const validLink = join(root, 'valid-link.txt')
    const brokenLink = join(root, 'broken-link.txt')
    if (
      (await trySymlink(join(root, 'a.txt'), validLink)) &&
      (await trySymlink(join(root, '不存在-🦊'), brokenLink))
    ) {
      relPaths.push('valid-link.txt', 'broken-link.txt')
    }

    const porcelainRecords = relPaths.map((p) => `1 .M N... 100644 100644 100644 0 0 ${p}`)
    const porcelain = `# branch.oid ${OID_1}\0# branch.head main\0${porcelainRecords.join('\0')}\0`
    const exec: Exec = async (_file, args) => {
      const cmd = args[0]
      if (cmd === 'rev-parse') return ok(`${root}\n${gitDir}\n${gitDir}\n`)
      if (cmd === 'status') return ok(porcelain)
      if (cmd === 'config') return ok('')
      if (cmd === 'diff') return ok(' 1 file changed, 1 insertion(+)\n')
      if (cmd === 'for-each-ref') return ok('')
      if (cmd === 'log') return ok(`${OID_1}\x00init\x001700000000\n`)
      return ok('')
    }

    const result = await readStatus({
      projectPath: root,
      exec,
      cache: createRepoCache(),
      now: () => 1_700_000_000_000,
      watcherAlive: true,
    })

    const expectedHash = createHash('sha1')
    for (const record of porcelainRecords) expectedHash.update(record).update('\0')
    for (const rel of relPaths) {
      let sig: string
      try {
        const info = await lstat(join(root, rel))
        sig = `${info.size}:${info.mtimeMs}`
      } catch {
        sig = 'missing'
      }
      expectedHash.update(rel).update('\0').update(sig).update('\0')
    }

    expect(result.fingerprint).toBe(expectedHash.digest('hex'))
  })

  it('reads operation markers, FETCH_HEAD, config cache, and ref signatures', async () => {
    const root = await makeTempDir()
    const gitDir = join(root, '.git-worktree')
    const commonDir = join(root, '.git-common')
    await mkdir(join(gitDir, 'rebase-merge'), { recursive: true })
    await mkdir(join(commonDir, 'refs', 'heads'), { recursive: true })
    await writeFile(join(gitDir, 'HEAD'), 'ref: refs/heads/main\n')
    await writeFile(join(gitDir, 'rebase-merge', 'msgnum'), '2\n')
    await writeFile(join(gitDir, 'rebase-merge', 'end'), '5\n')
    await writeFile(join(commonDir, 'config'), '[core]\n\trepositoryformatversion = 0\n')
    await writeFile(join(commonDir, 'packed-refs'), '# pack-refs\n')

    const worktreeFetch = join(gitDir, 'FETCH_HEAD')
    const commonFetch = join(commonDir, 'FETCH_HEAD')
    await writeFile(worktreeFetch, 'old')
    await writeFile(commonFetch, 'new')
    await utimes(worktreeFetch, 1_700_000_100, 1_700_000_100)
    await utimes(commonFetch, 1_700_000_250, 1_700_000_250)
    const newerFetchMs = Math.floor((await stat(commonFetch)).mtimeMs)

    let configCalls = 0
    let baseRefCalls = 0
    let upstreamCalls = 0
    const exec: Exec = async (_file, args) => {
      const cmd = args[0]
      if (cmd === 'rev-parse') return ok(`${root}\n${gitDir}\n${commonDir}\n`)
      if (cmd === 'status') return ok(`# branch.oid ${OID_1}\0# branch.head main\0`)
      if (cmd === 'config') {
        configCalls += 1
        return ok('remote.origin.url\ngit@github.com:KettuAI/Kettu.git\0')
      }
      if (cmd === 'for-each-ref') {
        if (args[1]?.includes('%(objecttype)')) {
          upstreamCalls += 1
          return ok('')
        }
        baseRefCalls += 1
        return ok('refs/heads/main\x00\n')
      }
      if (cmd === 'log') return ok(`${OID_1}\x00init\x001700000000\n`)
      return ok('')
    }

    const cache = createRepoCache()
    const first = await readStatus({
      projectPath: root,
      exec,
      cache,
      now: () => 1_700_000_300_000,
      watcherAlive: false,
    })
    expect(first.status.operation).toEqual({ kind: 'rebase', step: [2, 5] })
    expect(first.status.lastFetchedAt).toBe(newerFetchMs)
    expect(configCalls).toBe(1)
    expect(baseRefCalls).toBe(1)

    // Unchanged files hit both config and base-refs caches.
    await readStatus({
      projectPath: root,
      exec,
      cache,
      now: () => 1_700_000_301_000,
      watcherAlive: false,
    })
    expect(configCalls).toBe(1)
    expect(baseRefCalls).toBe(1)

    // Mutating config and packed-refs invalidates their cached signatures.
    await writeFile(
      join(commonDir, 'config'),
      '[core]\n\trepositoryformatversion = 0\n\tbare = false\n',
    )
    await writeFile(join(commonDir, 'packed-refs'), `# pack-refs\n${OID_1} refs/heads/main\n`)
    await readCachedConfig({ projectPath: root, exec, cache }, { root, gitDir, commonDir })
    expect(configCalls).toBe(2)

    await readStatus({
      projectPath: root,
      exec,
      cache,
      now: () => 1_700_000_302_000,
      watcherAlive: false,
    })
    expect(baseRefCalls).toBe(2)
    expect(upstreamCalls).toBe(3)
  })

  it('pre-reads summary metadata natively for repos, worktrees, and invalid .git', async () => {
    const dir = await makeTempDir()
    const globalConfig = join(dir, 'global.gitconfig')
    await writeFile(globalConfig, '[user]\n\tname = Kettu\n')

    // Standard repo with an index at the large-repo threshold.
    const stdRepo = join(dir, 'std')
    const stdGit = join(stdRepo, '.git')
    await mkdir(stdGit, { recursive: true })
    await writeFile(join(stdGit, 'index'), 'x'.repeat(64))
    await writeFile(join(stdGit, 'config'), '[core]\n\tbare = false\n')

    // Linked worktree with UTF-8 BOM, case-insensitive gitdir pointer, and relative commondir.
    const wtRoot = join(dir, 'wt')
    const commonDir = join(dir, 'common.git')
    const wtGitDir = join(commonDir, 'worktrees', 'wt')
    await mkdir(wtRoot, { recursive: true })
    await mkdir(wtGitDir, { recursive: true })
    await writeFile(join(wtRoot, '.git'), '\uFEFFGITDIR: ../common.git/worktrees/wt\r\n')
    await writeFile(join(wtGitDir, 'commondir'), '../..\n')
    await writeFile(join(wtGitDir, 'index'), 'small')
    await writeFile(join(commonDir, 'config'), '[core]\n\trepositoryformatversion = 0\n')

    // Plain folder without a valid .git entry.
    const plainRepo = join(dir, 'plain')
    await mkdir(plainRepo, { recursive: true })
    await writeFile(join(plainRepo, '.git'), '')

    const statusArgsByCwd = new Map<string, string[][]>()
    const configCallsByCwd = new Map<string, number>()
    let remoteUrl = 'git@github.com:KettuAI/Kettu.git'
    const exec: Exec = async (_file, args, options) => {
      const cwd = options.cwd ?? ''
      if (args[0] === 'status') {
        const list = statusArgsByCwd.get(cwd) ?? []
        list.push([...args])
        statusArgsByCwd.set(cwd, list)
        return ok(`# branch.oid ${OID_1}\0# branch.head main\0`)
      }
      if (args[0] === 'config') {
        configCallsByCwd.set(cwd, (configCallsByCwd.get(cwd) ?? 0) + 1)
        return ok(`remote.origin.url\n${remoteUrl}\0`)
      }
      return ok('')
    }

    let clock = 10_000
    const summaries = createRepositorySummaries(
      exec,
      () => clock,
      (root) => root,
      undefined,
      { largeIndexBytes: 32, globalConfigFiles: () => [globalConfig] },
    )

    const initial = await summaries([
      { root: stdRepo, name: 'std', source: 'root' },
      { root: wtRoot, name: 'wt', source: 'discovered' },
      { root: plainRepo, name: 'plain', source: 'discovered' },
    ])
    expect(initial[0]?.github).toEqual({ owner: 'KettuAI', repo: 'Kettu' })
    expect(statusArgsByCwd.get(stdRepo)?.[0]).toContain('--untracked-files=no')
    expect(statusArgsByCwd.get(wtRoot)?.[0]).toContain('--untracked-files=normal')
    expect(statusArgsByCwd.get(plainRepo)?.[0]).toContain('--untracked-files=normal')
    expect(configCallsByCwd.get(stdRepo)).toBe(1)
    expect(configCallsByCwd.get(wtRoot)).toBe(1)
    expect(configCallsByCwd.get(plainRepo)).toBe(1)

    // Invalidating summaries with unchanged config files hits config cache for resolved repos only.
    summaries.invalidate(stdRepo)
    summaries.invalidate(wtRoot)
    summaries.invalidate(plainRepo)
    clock += 1_000
    await summaries([
      { root: stdRepo, name: 'std', source: 'root' },
      { root: wtRoot, name: 'wt', source: 'discovered' },
      { root: plainRepo, name: 'plain', source: 'discovered' },
    ])
    expect(configCallsByCwd.get(stdRepo)).toBe(1)
    expect(configCallsByCwd.get(wtRoot)).toBe(1)
    expect(configCallsByCwd.get(plainRepo)).toBe(2)

    // Mutating the worktree common config busts wt config cache; mutating global config busts both.
    await writeFile(
      join(commonDir, 'config'),
      '[core]\n\trepositoryformatversion = 0\n\tbare = false\n',
    )
    remoteUrl = 'git@github.com:KettuAI/ios.git'
    summaries.invalidate(wtRoot)
    const afterCommonChange = await summaries([{ root: wtRoot, name: 'wt', source: 'discovered' }])
    expect(configCallsByCwd.get(wtRoot)).toBe(2)
    expect(afterCommonChange[0]?.github).toEqual({ owner: 'KettuAI', repo: 'ios' })

    await writeFile(globalConfig, '[user]\n\tname = Kettu Updated\n')
    summaries.invalidate(stdRepo)
    const afterGlobalChange = await summaries([{ root: stdRepo, name: 'std', source: 'root' }])
    expect(configCallsByCwd.get(stdRepo)).toBe(2)
    expect(afterGlobalChange[0]?.github).toEqual({ owner: 'KettuAI', repo: 'ios' })
  })

  it('reads operation markers and bounded rebase steps natively', async () => {
    const root = await makeTempDir()
    const gitDir = join(root, '.git')
    await mkdir(gitDir, { recursive: true })
    await writeFile(join(gitDir, 'HEAD'), 'ref: refs/heads/main\n')

    const exec: Exec = async (_file, args) => {
      const cmd = args[0]
      if (cmd === 'rev-parse') return ok(`${root}\n${gitDir}\n${gitDir}\n`)
      if (cmd === 'status') return ok(`# branch.oid ${OID_1}\0# branch.head main\0`)
      if (cmd === 'config') return ok('')
      if (cmd === 'for-each-ref') return ok('')
      if (cmd === 'log') return ok(`${OID_1}\x00init\x001700000000\n`)
      return ok('')
    }

    const readOp = async () =>
      (
        await readStatus({
          projectPath: root,
          exec,
          cache: createRepoCache(),
          now: () => 1_700_000_000_000,
          watcherAlive: true,
        })
      ).status.operation

    expect(await readOp()).toBeNull()

    await writeFile(join(gitDir, 'REVERT_HEAD'), `${OID_1}\n`)
    expect(await readOp()).toEqual({ kind: 'revert' })

    await writeFile(join(gitDir, 'CHERRY_PICK_HEAD'), `${OID_1}\n`)
    expect(await readOp()).toEqual({ kind: 'cherry-pick' })

    await writeFile(join(gitDir, 'MERGE_HEAD'), `${OID_1}\n`)
    expect(await readOp()).toEqual({ kind: 'merge' })

    // `git am` uses rebase-apply/applying and must not mask as a rebase.
    const applyDir = join(gitDir, 'rebase-apply')
    await mkdir(applyDir, { recursive: true })
    await writeFile(join(applyDir, 'applying'), '')
    await writeFile(join(applyDir, 'next'), '3\n')
    await writeFile(join(applyDir, 'last'), '7\n')
    expect(await readOp()).toEqual({ kind: 'merge' })

    await rm(join(gitDir, 'MERGE_HEAD'))
    await rm(join(gitDir, 'CHERRY_PICK_HEAD'))
    await rm(join(gitDir, 'REVERT_HEAD'))
    expect(await readOp()).toBeNull()

    // Removing `applying` switches rebase-apply back to a regular rebase.
    await rm(join(applyDir, 'applying'))
    expect(await readOp()).toEqual({ kind: 'rebase', step: [3, 7] })

    // Invalid, zero, missing, and oversized step files drop `step` without failing.
    const mergeDir = join(gitDir, 'rebase-merge')
    await mkdir(mergeDir, { recursive: true })
    await writeFile(join(mergeDir, 'msgnum'), '2\n')
    await writeFile(join(mergeDir, 'end'), '0\n')
    expect(await readOp()).toEqual({ kind: 'rebase' })

    await writeFile(join(mergeDir, 'end'), 'not-a-number\n')
    expect(await readOp()).toEqual({ kind: 'rebase' })

    await writeFile(join(mergeDir, 'msgnum'), `${' '.repeat(4096)}2\n`)
    await writeFile(join(mergeDir, 'end'), '5\n')
    expect(await readOp()).toEqual({ kind: 'rebase' })
  })
})
