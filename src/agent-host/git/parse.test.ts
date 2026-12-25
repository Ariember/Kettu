import { describe, expect, it } from 'vitest'
import { LocalizedError } from '../localized-error'
import { readCommitDetails, readIncoming } from './details'
import { listNewCommits } from './events'
import type { Exec, ExecResult } from './exec'
import { readBranchGraph, readBranchGraphRefs } from './graph'
import {
  parseAuthoredLog,
  parseBranchGraphLog,
  parseBranchGraphRefs,
  parseCommitHeader,
  parseLocalTags,
  parseLog,
  parseNameStatusWithNumstat,
  parseOidLines,
  parsePullRequestCommits,
  parseRemoteTagNames,
} from './parse'
import { readPullRequestContext } from './pull-request-context'

const OID_1 = '1'.repeat(40)
const OID_2 = '2'.repeat(40)
const OID_3 = '3'.repeat(40)
const SHA256_OID = 'abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789'

function ok(stdout: string): ExecResult {
  return { code: 0, stdout, stderr: '', failure: null, message: '' }
}

function exit(code: number, stderr = ''): ExecResult {
  return { code, stdout: '', stderr, failure: null, message: `exit ${code}` }
}

describe('native git history parsers', () => {
  it('parses branch graph refs into a Map with insertion order, peeled tags, detached HEAD, and localeCompare', async () => {
    const output = [
      `refs/tags/v1.0.0\0${OID_3}\0${OID_1}\0\0`,
      `refs/remotes/origin/HEAD\0${OID_1}\0\0refs/remotes/origin/main\0`,
      `refs/remotes/origin/main\0${OID_1}\0\0\0`,
      `refs/heads/zeta\0${OID_1}\0\0\0`,
      `refs/heads/Beta\0${OID_1}\0\0\0`,
      `refs/heads/alpha\0${OID_1}\0\0\0`,
      `refs/heads/main\0${OID_1}\0\0\0`,
      `refs/tags/light\0${OID_2}\0\0\0`,
      `refs/heads/bad-oid\0not-an-oid\0\0\0`,
      '',
    ].join('\r\n')

    const refs = await parseBranchGraphRefs(output, 'main', null)
    expect(refs).toBeInstanceOf(Map)
    expect([...refs.keys()]).toEqual([OID_1, OID_2])

    const expectedLocals = ['alpha', 'Beta', 'zeta'].sort((a, b) => a.localeCompare(b))
    expect(refs.get(OID_1)).toEqual([
      { name: 'main', kind: 'local', current: true },
      ...expectedLocals.map((name) => ({ name, kind: 'local' as const, current: false })),
      {
        name: 'origin/main',
        kind: 'remote',
        current: false,
        remote: 'origin',
        coveredByLocal: true,
      },
      { name: 'v1.0.0', kind: 'tag', current: false },
    ])
    expect(refs.get(OID_2)).toEqual([{ name: 'light', kind: 'tag', current: false }])

    const detached = await parseBranchGraphRefs(output, null, OID_3)
    expect([...detached.keys()]).toEqual([OID_1, OID_2, OID_3])
    expect(detached.get(OID_3)).toEqual([{ name: 'HEAD', kind: 'head', current: true }])
  })

  it('parses branch graph log records across CRLF, multi-parents, NUL subjects, and invalid timestamps', async () => {
    const output = [
      `${OID_1}\0${OID_2} ${SHA256_OID}\0Alice\0 alice@example.com \x001700000010\0Merge\0part\r`,
      `\r\n${OID_2}\0\0Bob\0bob@example.com\0not-a-number\0Initial`,
      `\nshort-oid\0\0x\0y\x00100\0ignored`,
      `\n${OID_3}\0\0missing-time\0x@y.z`,
      '\n',
    ].join('\x1e')

    expect(await parseBranchGraphLog(output)).toEqual([
      {
        oid: OID_1,
        parents: [OID_2, SHA256_OID],
        authorName: 'Alice',
        authorEmail: 'alice@example.com',
        coAuthors: [],
        time: 1700000010,
        subject: 'Merge',
      },
      {
        oid: OID_2,
        parents: [],
        authorName: 'Bob',
        authorEmail: 'bob@example.com',
        coAuthors: [],
        time: 0,
        subject: 'Initial',
      },
    ])
  })

  it('parses commit headers with CRLF bodies, embedded NULs, and returns null for invalid OIDs', async () => {
    const output = `${OID_1}\0${OID_2} garbage ${OID_3}\0Ada\0ada@example.com\x001700000100\0Title  \r\n\r\nLine 1\r\nLine\0two\r\n`
    expect(await parseCommitHeader(output)).toEqual({
      oid: OID_1,
      parents: [OID_2, OID_3],
      authorName: 'Ada',
      authorEmail: 'ada@example.com',
      coAuthors: [],
      time: 1700000100,
      subject: 'Title',
      body: 'Line 1\nLine\0two',
    })
    expect(await parseCommitHeader('')).toBeNull()
    expect(await parseCommitHeader('not-an-oid\0\0Ada\0ada@example.com\x000\0Title')).toBeNull()
  })

  it('parses name-status and merges numstat counts for renames, copies, binaries, and special paths', async () => {
    const names = [
      '\nA',
      'dir/with spaces.ts',
      'R100',
      'old name.ts',
      'new name.ts',
      'C080',
      'src.ts',
      'copy.ts',
      'D',
      'removed.ts',
      'T',
      'sym.link',
      'U',
      'conflict.ts',
      'M',
      'missing-numstat.ts',
      '',
    ].join('\0')
    const numstat = [
      '\n12\t0\tdir/with spaces.ts',
      '4\t2\t',
      'old name.ts',
      'new name.ts',
      '-\t-\tsym.link',
      '0\t9\tremoved.ts',
      '',
    ].join('\0')

    expect(await parseNameStatusWithNumstat(names, numstat)).toEqual([
      {
        path: 'dir/with spaces.ts',
        oldPath: null,
        status: 'added',
        insertions: 12,
        deletions: 0,
      },
      {
        path: 'new name.ts',
        oldPath: 'old name.ts',
        status: 'renamed',
        insertions: 4,
        deletions: 2,
      },
      {
        path: 'copy.ts',
        oldPath: 'src.ts',
        status: 'copied',
        insertions: null,
        deletions: null,
      },
      {
        path: 'removed.ts',
        oldPath: null,
        status: 'deleted',
        insertions: 0,
        deletions: 9,
      },
      {
        path: 'sym.link',
        oldPath: null,
        status: 'typechange',
        insertions: null,
        deletions: null,
      },
      {
        path: 'conflict.ts',
        oldPath: null,
        status: 'conflicted',
        insertions: null,
        deletions: null,
      },
      {
        path: 'missing-numstat.ts',
        oldPath: null,
        status: 'modified',
        insertions: null,
        deletions: null,
      },
    ])
  })

  it('parses normal log, authored log, OID lines, PR commits, and local/remote tags', async () => {
    expect(
      await parseLog(
        `${OID_1}\0feat: one\r\x001700000001\r\n${OID_2}\0pre-epoch\0-10\n${OID_3}\0bad\0NaN\n\0empty\x001\n`,
      ),
    ).toEqual([
      { oid: OID_1, subject: 'feat: one', time: 1700000001 },
      { oid: OID_2, subject: 'pre-epoch', time: -10 },
      { oid: OID_3, subject: 'bad', time: 0 },
    ])

    const authored = await parseAuthoredLog(
      `${OID_1}\0one\r\x00100\0Alice\r\n${OID_2}\0two\x00200\n`,
    )
    expect(authored).toEqual([
      { oid: OID_1, subject: 'one', time: 100, author: 'Alice' },
      { oid: OID_2, subject: 'two', time: 200, author: '' },
    ])

    expect(
      await parseOidLines(`${OID_1}\n  ${SHA256_OID}\r\n${SHA256_OID.toUpperCase()}\nshort\n`),
    ).toEqual([OID_1, SHA256_OID])

    expect(
      await parsePullRequestCommits(
        '  Subject 1 \x1f  Body 1  \x1e  \x1f skipped \x1eSubject 2\x1f',
      ),
    ).toEqual([
      { subject: 'Subject 1', body: 'Body 1' },
      { subject: 'Subject 2', body: '' },
    ])

    const tooLongEmoji = '\u{1F680}'.repeat(126)
    expect(
      await parseLocalTags(
        [
          `refs/tags/v1.0.0\0commit\0${OID_1}\0\0`,
          `refs/tags/v1.1.0\0tag\0${OID_3}\0${OID_2}\0commit`,
          `refs/tags/non-commit\0tag\0${OID_3}\0${OID_2}\0blob`,
          `refs/tags/release/v1.lock\0commit\0${OID_1}\0\0`,
          `refs/tags/-inject\0commit\0${OID_1}\0\0`,
          `refs/tags/${tooLongEmoji}\0commit\0${OID_1}\0\0`,
        ].join('\r\n'),
      ),
    ).toEqual([
      { name: 'v1.0.0', oid: OID_1, annotated: false },
      { name: 'v1.1.0', oid: OID_2, annotated: true },
    ])

    const remoteTags = await parseRemoteTagNames(
      `${OID_1}\trefs/tags/v1.0.0\n${OID_2}\trefs/tags/v1.0.0^{}\r\n${OID_3}\trefs/heads/main\n`,
    )
    expect(remoteTags).toEqual(new Set(['v1.0.0']))
  })
})

describe('git history readers orchestration with native parsers', () => {
  it('reads paginated branch graph and preserves hasMore, nextSkip, and refs', async () => {
    const exec: Exec = async (_file, args) => {
      if (args[0] === 'rev-parse') return ok(`${OID_1}\n`)
      if (args[0] === 'symbolic-ref') return ok('refs/heads/main\n')
      if (args[0] === 'remote') return ok('')
      if (args[0] === 'for-each-ref') return ok(`refs/heads/main\0${OID_1}\0\0\0\n`)
      if (args[0] === 'log') {
        return ok(
          `${OID_1}\0${OID_2}\0Alice\0a@example.com\x00100\0Head\x1e\n${OID_2}\0\0Bob\0b@example.com\x0050\0Older\x1e\n`,
        )
      }
      throw new Error(`Unexpected git args: ${args.join(' ')}`)
    }

    const refs = await readBranchGraphRefs(exec, '/repo')
    const page = await readBranchGraph(exec, '/repo', { limit: 1, skip: 0 }, refs)
    expect(page).toEqual({
      commits: [
        {
          oid: OID_1,
          shortOid: OID_1.slice(0, 7),
          parents: [OID_2],
          subject: 'Head',
          authorName: 'Alice',
          authorEmail: 'a@example.com',
          coAuthors: [],
          authoredAt: 100_000,
          refs: [{ name: 'main', kind: 'local', current: true }],
          onRemote: false,
        },
      ],
      headOid: OID_1,
      currentBranch: 'main',
      detached: false,
      hasMore: true,
      nextSkip: 1,
      remotes: [],
    })
  })

  it('throws LocalizedError on malformed commit header and converts incoming/PR/new commit outputs', async () => {
    const badHeaderExec: Exec = async () => ok('not-an-oid\0\0\0\0\0')
    await expect(readCommitDetails(badHeaderExec, '/repo', OID_1)).rejects.toBeInstanceOf(
      LocalizedError,
    )

    const incomingExec: Exec = async () => ok(`${OID_1}\0Incoming fix\x00123\0Carol\n`)
    expect(await readIncoming(incomingExec, '/repo', 'origin/main')).toEqual([
      {
        oid: OID_1,
        subject: 'Incoming fix',
        authoredAt: 123_000,
        pushed: true,
        authorName: 'Carol',
      },
    ])

    const prExec: Exec = async (_file, args) => {
      if (args[0] === 'log') return ok('Add feature\x1fDetails\x1e')
      if (args.includes('--name-status')) return ok('A\0feat.ts\0')
      if (args.includes('--numstat')) return ok('7\t0\tfeat.ts\0')
      return exit(1, 'unexpected')
    }
    expect(
      await readPullRequestContext(prExec, '/repo', {
        branch: 'feat',
        base: 'main',
        baseRef: 'origin/main',
      }),
    ).toEqual({
      branch: 'feat',
      base: 'main',
      commits: [{ subject: 'Add feature', body: 'Details' }],
      files: [{ path: 'feat.ts', oldPath: null, status: 'added', insertions: 7, deletions: 0 }],
    })

    const newCommitsExec: Exec = async () =>
      ok(`${OID_1}\0New commit\x00200\n${OID_2}\0Old commit\x00100\n`)
    expect(await listNewCommits(newCommitsExec, '/repo', OID_2, OID_1, 150)).toEqual([
      { oid: OID_1, subject: 'New commit' },
    ])
    expect(await listNewCommits(newCommitsExec, '/repo', OID_2, OID_1, Number.NaN)).toEqual([])
  })
})
