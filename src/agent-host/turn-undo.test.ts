import { writeFileSync } from 'node:fs'
import { access, link, mkdir, readFile, rm, stat, symlink, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { compactHostDiff } from './threads/native-diff'
import type { DiffContent, ToolEntry } from '@shared/thread'
import type * as acp from '@agentclientprotocol/sdk/unstable'
import { inWholeFile } from './acp/agy-tools'
import { toolContent } from './acp/mapper'
import { diffHunks } from './codex/mapper'
import { applyTurnUndo, collectTurnFileOps, previewTurnUndo, reverseFileOps } from './turn-undo'
import { tempFolder } from './testing/temp'

const dirs: string[] = []

async function makeWorkspace(): Promise<string> {
  const dir = await tempFolder('kettu-turn-undo-')
  dirs.push(dir)
  return dir
}

afterEach(async () => {
  for (const dir of dirs.splice(0)) {
    await rm(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
  }
})

function tool(overrides: Partial<ToolEntry> & { id: string }): ToolEntry {
  return {
    kind: 'tool',
    title: 'Edit',
    toolKind: 'edit',
    status: 'completed',
    content: [],
    locations: [],
    permission: null,
    permissionResult: null,
    ...overrides,
  }
}

async function exists(filePath: string): Promise<boolean> {
  try {
    await access(filePath)
    return true
  } catch {
    return false
  }
}

describe('turn-undo engine', () => {
  it('distinguishes unpaired UTF-16 units, real astral characters and replacement characters', async () => {
    const oldText = 'before \ud800 \u{10000} \udfff \ufffd'
    const newText = 'after \udfff \u{107ff} \ud800 \ufffd'
    const ops = [{ kind: 'edit' as const, oldText, newText }]
    await expect(reverseFileOps({ exists: true, text: newText }, ops)).resolves.toEqual({
      ok: true,
      action: 'revert',
      afterExists: true,
      afterText: oldText,
    })
    await expect(
      reverseFileOps({ exists: true, text: newText.toWellFormed() }, ops),
    ).resolves.toMatchObject({
      ok: false,
      status: 'conflict',
      reason: 'content_mismatch',
    })
  })

  it('reverts a single-file edit and preserves CRLF line endings', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'a.ts')
    await writeFile(file, 'const a = 1\r\nconst b = 20\r\n', 'utf8')

    const entries = [
      tool({
        id: 't1',
        content: [{ type: 'diff', path: file, oldText: 'const b = 2', newText: 'const b = 20' }],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)
    expect(preview.conflicts).toEqual([])
    expect(preview.affectedFiles).toHaveLength(1)
    expect(preview.affectedFiles[0]).toMatchObject({
      path: 'a.ts',
      action: 'revert',
      status: 'ready',
      beforeText: 'const a = 1\nconst b = 20\n',
      afterText: 'const a = 1\nconst b = 2\n',
      editCount: 1,
    })

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied).toEqual({
      status: 'applied',
      revertedFiles: ['a.ts'],
      deletedFiles: [],
      restoredFiles: [],
    })
    expect(await readFile(file, 'utf8')).toBe('const a = 1\r\nconst b = 2\r\n')
  })

  it('reverses multiple edits to the same file in strict reverse chronological order', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'chain.ts')
    // Turn changed: v1 -> v2 -> v3
    await writeFile(file, 'export const version = "v3"\n', 'utf8')

    const entries = [
      tool({
        id: 't1',
        content: [
          {
            type: 'diff',
            path: file,
            oldText: 'export const version = "v1"',
            newText: 'export const version = "v2"',
          },
        ],
      }),
      tool({
        id: 't2',
        content: [
          {
            type: 'diff',
            path: 'chain.ts',
            oldText: 'export const version = "v2"',
            newText: 'export const version = "v3"',
          },
        ],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)
    expect(preview.affectedFiles[0]).toMatchObject({
      path: 'chain.ts',
      action: 'revert',
      status: 'ready',
      afterText: 'export const version = "v1"\n',
      editCount: 2,
    })

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(result.status).toBe('applied')
    expect(await readFile(file, 'utf8')).toBe('export const version = "v1"\n')
  })

  it('undoes a multi-file turn with edit, create (delete), and delete (restore) atomically', async () => {
    const root = await makeWorkspace()
    const edited = path.join(root, 'src', 'app.ts')
    const created = path.join(root, 'src', 'new.ts')
    const deleted = path.join(root, 'old', 'nested', 'gone.ts')

    await mkdir(path.join(root, 'src'), { recursive: true })
    await writeFile(edited, 'export const name = "after"\n', 'utf8')
    await writeFile(created, 'export const fresh = 2\n', 'utf8')

    const entries = [
      tool({
        id: 't1',
        content: [
          {
            type: 'diff',
            path: edited,
            oldText: 'export const name = "before"',
            newText: 'export const name = "after"',
          },
        ],
      }),
      // Created then edited in the same turn -> undo should delete the file.
      tool({
        id: 't2',
        content: [
          { type: 'diff', path: created, oldText: null, newText: 'export const fresh = 1\n' },
        ],
      }),
      tool({
        id: 't3',
        content: [
          {
            type: 'diff',
            path: created,
            oldText: 'export const fresh = 1',
            newText: 'export const fresh = 2',
          },
        ],
      }),
      tool({
        id: 't4',
        toolKind: 'delete',
        content: [
          { type: 'diff', path: deleted, oldText: 'export const restored = true\n', newText: '' },
        ],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)
    expect(preview.affectedFiles.map((f) => [f.path, f.action, f.status])).toEqual([
      ['src/app.ts', 'revert', 'ready'],
      ['src/new.ts', 'delete', 'ready'],
      ['old/nested/gone.ts', 'restore', 'ready'],
    ])

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(result).toEqual({
      status: 'applied',
      revertedFiles: ['src/app.ts'],
      deletedFiles: ['src/new.ts'],
      restoredFiles: ['old/nested/gone.ts'],
    })
    expect(await readFile(edited, 'utf8')).toBe('export const name = "before"\n')
    expect(await exists(created)).toBe(false)
    expect(await readFile(deleted, 'utf8')).toBe('export const restored = true\n')
  })

  it('reverses whole-file writes cleanly when a later edit touched unrelated lines', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'lines.txt')
    const beforeTurn =
      ['L1', 'L2', 'L3', 'L4', 'L5', 'L6', 'L7', 'L8', 'L9', 'L10'].join('\n') + '\n'
    const afterTurn1 =
      ['L1', 'L2-turn1', 'L3', 'L4', 'L5', 'L6', 'L7', 'L8', 'L9', 'L10'].join('\n') + '\n'
    const afterTurn2 =
      ['L1', 'L2-turn1', 'L3', 'L4', 'L5', 'L6', 'L7', 'L8', 'L9', 'L10-turn2'].join('\n') + '\n'
    await writeFile(file, afterTurn2, 'utf8')

    const entries = [
      tool({
        id: 't1',
        content: [{ type: 'diff', path: file, oldText: beforeTurn, newText: afterTurn1 }],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)
    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(result.status).toBe('applied')
    expect(await readFile(file, 'utf8')).toBe(
      ['L1', 'L2', 'L3', 'L4', 'L5', 'L6', 'L7', 'L8', 'L9', 'L10-turn2'].join('\n') + '\n',
    )
  })

  it('writes zero files when any file in a multi-file turn conflicts with later edits', async () => {
    const root = await makeWorkspace()
    const cleanFile = path.join(root, 'clean.ts')
    const conflictedFile = path.join(root, 'conflict.ts')
    await writeFile(cleanFile, 'export const ok = 2\n', 'utf8')
    await writeFile(conflictedFile, 'export const value = "later-edit"\n', 'utf8')

    const entries = [
      tool({
        id: 't1',
        content: [
          {
            type: 'diff',
            path: cleanFile,
            oldText: 'export const ok = 1',
            newText: 'export const ok = 2',
          },
          {
            type: 'diff',
            path: conflictedFile,
            oldText: 'export const value = "orig"',
            newText: 'export const value = "turn1"',
          },
        ],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(false)
    expect(preview.conflicts).toEqual([{ path: 'conflict.ts', reason: 'content_mismatch' }])

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(result.status).toBe('conflict')
    // Zero partial writes: the clean file remains untouched on disk.
    expect(await readFile(cleanFile, 'utf8')).toBe('export const ok = 2\n')
    expect(await readFile(conflictedFile, 'utf8')).toBe('export const value = "later-edit"\n')
  })

  it('detects ambiguous matches, modified new files, and restored-path collisions as conflicts', async () => {
    const root = await makeWorkspace()
    const dupFile = path.join(root, 'dup.ts')
    const newFile = path.join(root, 'created.ts')
    const recreatedFile = path.join(root, 'deleted.ts')
    await writeFile(dupFile, 'const x = 2\nconst x = 2\n', 'utf8')
    await writeFile(newFile, 'created\nlater addition\n', 'utf8')
    await writeFile(recreatedFile, 'recreated by user\n', 'utf8')

    const entries = [
      tool({
        id: 't1',
        content: [{ type: 'diff', path: dupFile, oldText: 'const x = 1', newText: 'const x = 2' }],
      }),
      tool({
        id: 't2',
        content: [{ type: 'diff', path: newFile, oldText: null, newText: 'created\n' }],
      }),
      tool({
        id: 't3',
        toolKind: 'delete',
        content: [{ type: 'diff', path: recreatedFile, oldText: 'old content\n', newText: '' }],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(false)
    expect(preview.conflicts).toEqual([
      { path: 'dup.ts', reason: 'ambiguous_match' },
      { path: 'created.ts', reason: 'modified_after_turn' },
      { path: 'deleted.ts', reason: 'file_already_exists' },
    ])
  })

  it('detects stale files modified after preview opened, writes nothing, and returns fresh re-verification', async () => {
    const root = await makeWorkspace()
    const fileA = path.join(root, 'a.ts')
    const fileB = path.join(root, 'b.ts')
    await writeFile(fileA, 'const a = 2\n', 'utf8')
    await writeFile(fileB, 'const b = 2\nconst extra = 0\n', 'utf8')

    const entries = [
      tool({
        id: 't1',
        content: [
          { type: 'diff', path: fileA, oldText: 'const a = 1', newText: 'const a = 2' },
          { type: 'diff', path: fileB, oldText: 'const b = 1', newText: 'const b = 2' },
        ],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    // User edits fileB after preview was generated (even on an unrelated line).
    await writeFile(fileB, 'const b = 2\nconst extra = 999\n', 'utf8')

    const stale = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(stale.status).toBe('stale')
    if (stale.status !== 'stale') throw new Error('expected stale')
    expect(stale.changedPaths).toEqual(['b.ts'])
    expect(stale.preview.canApply).toBe(true)
    // Nothing was written to disk on stale detection.
    expect(await readFile(fileA, 'utf8')).toBe('const a = 2\n')
    expect(await readFile(fileB, 'utf8')).toBe('const b = 2\nconst extra = 999\n')

    // Re-confirming with the fresh digests succeeds cleanly and preserves the unrelated edit.
    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: stale.preview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('applied')
    expect(await readFile(fileA, 'utf8')).toBe('const a = 1\n')
    expect(await readFile(fileB, 'utf8')).toBe('const b = 1\nconst extra = 999\n')
  })

  it('blocks unsupported or insufficient before-snapshot edits without partial writes', async () => {
    const root = await makeWorkspace()
    const clean = path.join(root, 'clean.ts')
    const bulk = path.join(root, 'bulk.ts')
    await writeFile(clean, 'const ok = 2\n', 'utf8')
    await writeFile(bulk, 'bar bar\n', 'utf8')

    const entries = [
      tool({
        id: 't1',
        content: [{ type: 'diff', path: clean, oldText: 'const ok = 1', newText: 'const ok = 2' }],
      }),
      tool({
        id: 't2',
        toolKind: 'delete',
        locations: [{ path: path.join(root, 'no-snapshot.ts') }],
        content: [],
      }),
      tool({
        id: 't3',
        rawInput: JSON.stringify({
          file_path: bulk,
          old_string: 'foo',
          new_string: 'bar',
          replace_all: true,
        }),
        content: [{ type: 'diff', path: bulk, oldText: 'foo', newText: 'bar' }],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(false)
    expect(preview.conflicts).toEqual([
      { path: 'no-snapshot.ts', reason: 'missing_before_snapshot' },
      { path: 'bulk.ts', reason: 'replace_all_unsupported' },
    ])

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(result.status).toBe('conflict')
    expect(await readFile(clean, 'utf8')).toBe('const ok = 2\n')
  })

  it('rejects workspace path traversal, .git paths, and symlink escapes', async () => {
    const root = await makeWorkspace()
    const outsideDir = await makeWorkspace()
    const outsideFile = path.join(outsideDir, 'secret.txt')
    await writeFile(outsideFile, 'secret-after\n', 'utf8')

    const fileLink = path.join(root, 'link.txt')
    await symlink(outsideFile, fileLink)

    const dirLink = path.join(root, 'escaped-dir')
    await symlink(outsideDir, dirLink)

    const entries = [
      tool({
        id: 't1',
        content: [
          { type: 'diff', path: '../outside.txt', oldText: 'a', newText: 'b' },
          { type: 'diff', path: outsideFile, oldText: 'secret-before', newText: 'secret-after' },
          { type: 'diff', path: path.join(root, '.git', 'config'), oldText: 'a', newText: 'b' },
          { type: 'diff', path: fileLink, oldText: 'secret-before', newText: 'secret-after' },
          {
            type: 'diff',
            path: path.join(dirLink, 'secret.txt'),
            oldText: 'secret-before',
            newText: 'secret-after',
          },
        ],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(false)
    expect(preview.conflicts).toEqual([
      { path: '../outside.txt', reason: 'outside_workspace' },
      { path: outsideFile, reason: 'outside_workspace' },
      { path: path.join(root, '.git', 'config'), reason: 'outside_workspace' },
      { path: 'link.txt', reason: 'symlink_not_allowed' },
      { path: 'escaped-dir/secret.txt', reason: 'outside_workspace' },
    ])

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(result.status).toBe('conflict')
    expect(await readFile(outsideFile, 'utf8')).toBe('secret-after\n')
  })

  it('rolls back already-written files if an unexpected mid-write I/O error occurs', async () => {
    const root = await makeWorkspace()
    const first = path.join(root, 'first.ts')
    const second = path.join(root, 'second.ts')
    const created = path.join(root, 'created.ts')
    await writeFile(first, 'first-after\n', 'utf8')
    await writeFile(second, 'second-after\n', 'utf8')
    await writeFile(created, 'created-body\n', 'utf8')

    const entries = [
      tool({
        id: 't1',
        content: [
          { type: 'diff', path: first, oldText: 'first-before', newText: 'first-after' },
          { type: 'diff', path: created, oldText: null, newText: 'created-body\n' },
          { type: 'diff', path: second, oldText: 'second-before', newText: 'second-after' },
        ],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    await expect(
      applyTurnUndo({
        workRoot: root,
        entries,
        expectedDigests: preview.fileDigests,
        platform: process.platform,
        beforeWrite: (relative) => {
          if (relative === 'second.ts') throw new Error('Simulated ENOSPC')
        },
      }),
    ).rejects.toThrow('Simulated ENOSPC')

    // Previously reverted and deleted files must be rolled back to their pre-apply contents.
    expect(await readFile(first, 'utf8')).toBe('first-after\n')
    expect(await readFile(created, 'utf8')).toBe('created-body\n')
    expect(await readFile(second, 'utf8')).toBe('second-after\n')
  })

  it('reverts, creates, and deletes across multiple workspace roots with longest-prefix attribution', async () => {
    const parent = await makeWorkspace()
    const subRepo = path.join(parent, 'kettu')
    const externalRepo = await makeWorkspace()
    await mkdir(path.join(subRepo, 'src'), { recursive: true })
    await mkdir(path.join(externalRepo, 'src'), { recursive: true })

    const subFile = path.join(subRepo, 'src', 'index.ts')
    const extFile = path.join(externalRepo, 'src', 'index.ts')
    const extCreated = path.join(externalRepo, 'src', 'new.ts')
    await writeFile(subFile, 'export const a = 2\n', 'utf8')
    await writeFile(extFile, 'export const b = 2\n', 'utf8')
    await writeFile(extCreated, 'brand new\n', 'utf8')

    const entries = [
      tool({
        id: 't-multi',
        content: [
          {
            type: 'diff',
            path: 'kettu/src/index.ts',
            oldText: 'export const a = 1',
            newText: 'export const a = 2',
          },
          {
            type: 'diff',
            path: extFile,
            oldText: 'export const b = 1',
            newText: 'export const b = 2',
          },
          { type: 'diff', path: extCreated, oldText: null, newText: 'brand new\n' },
        ],
      }),
    ]

    const preview = await previewTurnUndo({
      workRoot: parent,
      additionalRoots: [subRepo, externalRepo],
      entries,
      platform: process.platform,
    })

    expect(preview.canApply).toBe(true)
    expect(preview.conflicts).toEqual([])
    expect(preview.affectedFiles).toHaveLength(3)
    expect(preview.affectedFiles[0]).toMatchObject({
      path: 'kettu/src/index.ts',
      rootPath: subRepo,
      rootName: 'kettu',
      rootRelativePath: 'src/index.ts',
      action: 'revert',
      status: 'ready',
    })
    expect(preview.affectedFiles[1]).toMatchObject({
      rootPath: externalRepo,
      rootName: path.basename(externalRepo),
      rootRelativePath: 'src/index.ts',
      action: 'revert',
      status: 'ready',
    })
    expect(preview.roots).toEqual([
      { rootPath: subRepo, rootName: 'kettu', fileCount: 1, conflictCount: 0 },
      {
        rootPath: externalRepo,
        rootName: path.basename(externalRepo),
        fileCount: 2,
        conflictCount: 0,
      },
    ])

    const applied = await applyTurnUndo({
      workRoot: parent,
      additionalRoots: [subRepo, externalRepo],
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })

    expect(applied.status).toBe('applied')
    if (applied.status === 'applied') {
      expect(applied.revertedFiles).toHaveLength(2)
      expect(applied.deletedFiles).toHaveLength(1)
      expect(applied.roots).toEqual([
        { rootPath: subRepo, rootName: 'kettu', fileCount: 1 },
        { rootPath: externalRepo, rootName: path.basename(externalRepo), fileCount: 2 },
      ])
    }
    expect(await readFile(subFile, 'utf8')).toBe('export const a = 1\n')
    expect(await readFile(extFile, 'utf8')).toBe('export const b = 1\n')
    await expect(readFile(extCreated, 'utf8')).rejects.toThrow()
  })

  it('reports root attribution on multi-root conflicts and blocks .git or unauthorized roots', async () => {
    const primary = await makeWorkspace()
    const externalRepo = await makeWorkspace()
    const unauthorized = await makeWorkspace()
    await mkdir(path.join(externalRepo, '.git'), { recursive: true })

    const primaryFile = path.join(primary, 'a.ts')
    const extConflictFile = path.join(externalRepo, 'b.ts')
    const extGitConfig = path.join(externalRepo, '.git', 'config')
    const outsiderFile = path.join(unauthorized, 'c.ts')
    await writeFile(primaryFile, 'after-a\n', 'utf8')
    await writeFile(extConflictFile, 'edited-later\n', 'utf8')
    await writeFile(extGitConfig, '[core]\n', 'utf8')
    await writeFile(outsiderFile, 'outsider-after\n', 'utf8')

    const entries = [
      tool({
        id: 't-conflict',
        content: [
          { type: 'diff', path: primaryFile, oldText: 'before-a', newText: 'after-a' },
          { type: 'diff', path: extConflictFile, oldText: 'before-b', newText: 'after-b' },
          { type: 'diff', path: extGitConfig, oldText: '[core]', newText: '[core]\nfoo=bar' },
          {
            type: 'diff',
            path: outsiderFile,
            oldText: 'outsider-before',
            newText: 'outsider-after',
          },
        ],
      }),
    ]

    const preview = await previewTurnUndo({
      workRoot: primary,
      additionalRoots: [externalRepo],
      entries,
      platform: process.platform,
    })

    expect(preview.canApply).toBe(false)
    expect(preview.conflicts).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          rootPath: externalRepo,
          rootName: path.basename(externalRepo),
          reason: 'content_mismatch',
        }),
        expect.objectContaining({ path: extGitConfig, reason: 'outside_workspace' }),
        expect.objectContaining({ path: outsiderFile, reason: 'outside_workspace' }),
      ]),
    )

    const result = await applyTurnUndo({
      workRoot: primary,
      additionalRoots: [externalRepo],
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(result.status).toBe('conflict')
    // All-or-nothing: primaryFile must stay untouched when externalRepo has a conflict.
    expect(await readFile(primaryFile, 'utf8')).toBe('after-a\n')
  })

  it('rolls back across roots when a mid-write I/O error fails on the second root', async () => {
    const primary = await makeWorkspace()
    const externalRepo = await makeWorkspace()
    const first = path.join(primary, 'first.ts')
    const second = path.join(externalRepo, 'second.ts')
    await writeFile(first, 'first-after\n', 'utf8')
    await writeFile(second, 'second-after\n', 'utf8')

    const entries = [
      tool({
        id: 't-rollback',
        content: [
          { type: 'diff', path: first, oldText: 'first-before', newText: 'first-after' },
          { type: 'diff', path: second, oldText: 'second-before', newText: 'second-after' },
        ],
      }),
    ]

    const preview = await previewTurnUndo({
      workRoot: primary,
      additionalRoots: [externalRepo],
      entries,
      platform: process.platform,
    })
    expect(preview.canApply).toBe(true)

    await expect(
      applyTurnUndo({
        workRoot: primary,
        additionalRoots: [externalRepo],
        entries,
        expectedDigests: preview.fileDigests,
        platform: process.platform,
        beforeWrite: (_relative, index) => {
          if (index === 1) throw new Error('Simulated cross-root I/O failure')
        },
      }),
    ).rejects.toThrow('Simulated cross-root I/O failure')

    expect(await readFile(first, 'utf8')).toBe('first-after\n')
    expect(await readFile(second, 'utf8')).toBe('second-after\n')
  })
})

/** 生成用于结构化 Diff 测试的多行源文件文本（每行带唯一标识，超过压缩阈值）。 */
function buildLargeSource(lineCount: number, trailingNewline = true): string {
  const lines = Array.from(
    { length: lineCount },
    (_, i) => `export const entry_${String(i + 1).padStart(4, '0')} = ${i + 1} // payload-${i + 1}`,
  )
  return trailingNewline ? `${lines.join('\n')}\n` : lines.join('\n')
}

/** 通过 PR 1 归一化内核生成结构化 DiffContent，确保与生产协议严格一致。 */
function compactEdit(file: string, oldText: string, newText: string): DiffContent {
  return compactHostDiff(
    { type: 'diff', path: file, oldText, newText },
    { options: { threshold: 256, maxRatio: 0.9 } },
  )
}

describe('turn-undo engine structured diff hunks', () => {
  it('reverts a large single-hunk inline structured diff and preserves CRLF line endings', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'single-hunk.ts')
    const v0 = buildLargeSource(400)
    const v1 = v0.replace(
      'export const entry_0200 = 200 // payload-200',
      'export const entry_0200 = 2000 // updated-200\nexport const added_0200 = true',
    )
    const compacted = compactEdit(file, v0, v1)
    expect(compacted.oldStart).toBeDefined()
    expect(compacted.hunks).toBeUndefined()

    await writeFile(file, v1.replace(/\n/g, '\r\n'), 'utf8')
    const entries = [tool({ id: 't-single', content: [compacted] })]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)
    expect(preview.affectedFiles[0]).toMatchObject({
      path: 'single-hunk.ts',
      action: 'revert',
      status: 'ready',
      beforeText: v1,
      afterText: v0,
    })

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('applied')
    expect(await readFile(file, 'utf8')).toBe(v0.replace(/\n/g, '\r\n'))
  })

  it('atomically reverts a multi-hunk structured diff whose outer oldText/newText are empty', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'multi-hunk.ts')
    const v0 = buildLargeSource(500)
    const v1 = v0
      .replace(
        'export const entry_0020 = 20 // payload-20',
        'export const entry_0020 = 200 // changed-top',
      )
      .replace('export const entry_0250 = 250 // payload-250\n', '')
      .replace(
        'export const entry_0480 = 480 // payload-480',
        'export const entry_0480 = 4800 // changed-bottom\nexport const extra_bottom = 1',
      )
    const compacted = compactEdit(file, v0, v1)
    expect(compacted.oldText).toBe('')
    expect(compacted.newText).toBe('')
    expect(compacted.hunks?.length).toBe(3)

    await writeFile(file, v1, 'utf8')
    const entries = [tool({ id: 't-multi', content: [compacted] })]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)
    expect(preview.affectedFiles[0]).toMatchObject({
      path: 'multi-hunk.ts',
      action: 'revert',
      status: 'ready',
      afterText: v0,
    })

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('applied')
    expect(await readFile(file, 'utf8')).toBe(v0)
  })

  it('reverses 3 consecutive structured edits in the same turn (overlapping, adjacent, and disjoint)', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'chain-structured.ts')
    const v0 = buildLargeSource(500)
    // 第 1 次编辑：修改中部第 200 行与顶部第 10 行（多 Hunk）。
    const v1 = v0
      .replace(
        'export const entry_0010 = 10 // payload-10',
        'export const entry_0010 = 11 // step-1',
      )
      .replace(
        'export const entry_0200 = 200 // payload-200',
        'export const entry_0200 = 201 // step-1',
      )
    // 第 2 次编辑：叠加修改第 200 行并改动紧邻的第 201 行（单 Hunk）。
    const v2 = v1
      .replace('export const entry_0200 = 201 // step-1', 'export const entry_0200 = 202 // step-2')
      .replace(
        'export const entry_0201 = 201 // payload-201',
        'export const entry_0201 = 202 // adj-step-2',
      )
    // 第 3 次编辑：改动独立的尾部第 470 行并再次叠加顶部第 10 行（多 Hunk）。
    const v3 = v2
      .replace('export const entry_0010 = 11 // step-1', 'export const entry_0010 = 13 // step-3')
      .replace(
        'export const entry_0470 = 470 // payload-470',
        'export const entry_0470 = 473 // step-3',
      )

    const d1 = compactEdit(file, v0, v1)
    const d2 = compactEdit(file, v1, v2)
    const d3 = compactEdit(file, v2, v3)
    expect(d1.hunks?.length).toBe(2)
    expect(d2.oldStart).toBeDefined()
    expect(d3.hunks?.length).toBe(2)

    await writeFile(file, v3, 'utf8')
    const entries = [
      tool({ id: 't1', content: [d1] }),
      tool({ id: 't2', content: [d2] }),
      tool({ id: 't3', content: [d3] }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)
    expect(preview.affectedFiles[0]).toMatchObject({
      path: 'chain-structured.ts',
      action: 'revert',
      status: 'ready',
      editCount: 3,
      afterText: v0,
    })

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('applied')
    expect(await readFile(file, 'utf8')).toBe(v0)
  })

  it('reverts trailing newline toggling accurately for structured diffs', async () => {
    const root = await makeWorkspace()
    const fileA = path.join(root, 'drop-eol.ts')
    const fileB = path.join(root, 'add-eol.ts')

    // 有尾换行 -> 无尾换行（同时改顶部与尾部形成多 Hunk）。
    const a0 = buildLargeSource(300, true)
    const a1 = a0
      .replace(
        'export const entry_0015 = 15 // payload-15',
        'export const entry_0015 = 150 // edited',
      )
      .slice(0, -1)
    const diffA = compactEdit(fileA, a0, a1)
    expect(diffA.hunks?.at(-1)?.atEnd).toBe(true)

    // 无尾换行 -> 有尾换行（单 Hunk 内联）。
    const b0 = buildLargeSource(300, false)
    const b1 = `${b0}\n`
    const diffB = compactEdit(fileB, b0, b1)
    expect(diffB.atEnd).toBe(true)

    await writeFile(fileA, a1, 'utf8')
    await writeFile(fileB, b1, 'utf8')

    const entries = [
      tool({ id: 't-eol-a', content: [diffA] }),
      tool({ id: 't-eol-b', content: [diffB] }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('applied')
    expect(await readFile(fileA, 'utf8')).toBe(a0)
    expect(await readFile(fileB, 'utf8')).toBe(b0)
  })

  it('reports content_mismatch and writes zero bytes when disk content diverged after a structured edit', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'diverged.ts')
    const v0 = buildLargeSource(300)
    const v1 = v0
      .replace(
        'export const entry_0030 = 30 // payload-30',
        'export const entry_0030 = 300 // edited',
      )
      .replace(
        'export const entry_0260 = 260 // payload-260',
        'export const entry_0260 = 2600 // edited',
      )
    const compacted = compactEdit(file, v0, v1)
    expect(compacted.hunks?.length).toBe(2)

    // 外部又改写了第二个 hunk 中的行。
    const externallyEdited = v1.replace(
      'export const entry_0260 = 2600 // edited',
      'export const entry_0260 = 9999 // user-override',
    )
    await writeFile(file, externallyEdited, 'utf8')

    const entries = [tool({ id: 't-mismatch', content: [compacted] })]
    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(false)
    expect(preview.conflicts).toEqual([{ path: 'diverged.ts', reason: 'content_mismatch' }])
    expect(preview.affectedFiles[0]).toMatchObject({
      status: 'conflict',
      reason: 'content_mismatch',
    })

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('conflict')
    expect(await readFile(file, 'utf8')).toBe(externallyEdited)
  })

  it('reports ambiguous_match and refuses to guess when a duplicate block appears on disk', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'ambiguous.ts')
    const v0 = buildLargeSource(300)
    const v1 = v0.replace(
      'export const entry_0150 = 150 // payload-150',
      'export const entry_0150 = 1500 // changed',
    )
    const compacted = compactEdit(file, v0, v1)
    expect(compacted.oldStart).toBeDefined()
    expect(compacted.newText.length).toBeGreaterThan(0)

    // 外部在文件末尾额外复制了一份与该 hunk 完全相同的代码块，造成两处匹配歧义。
    const duplicatedOnDisk = `${v1}${compacted.newText}`
    await writeFile(file, duplicatedOnDisk, 'utf8')

    const entries = [tool({ id: 't-ambiguous', content: [compacted] })]
    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(false)
    expect(preview.conflicts).toEqual([{ path: 'ambiguous.ts', reason: 'ambiguous_match' }])

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('conflict')
    expect(await readFile(file, 'utf8')).toBe(duplicatedOnDisk)
  })

  it('deletes a file that was created and then edited via a structured multi-hunk diff in the same turn', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'created-then-edited.ts')
    const v0 = buildLargeSource(300)
    const v1 = v0
      .replace(
        'export const entry_0010 = 10 // payload-10',
        'export const entry_0010 = 100 // edited',
      )
      .replace(
        'export const entry_0280 = 280 // payload-280',
        'export const entry_0280 = 2800 // edited',
      )
    const compacted = compactEdit(file, v0, v1)
    expect(compacted.hunks?.length).toBe(2)

    await writeFile(file, v1, 'utf8')
    const entries = [
      tool({ id: 't-create', content: [{ type: 'diff', path: file, oldText: null, newText: v0 }] }),
      tool({ id: 't-edit', content: [compacted] }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)
    expect(preview.affectedFiles[0]).toMatchObject({
      path: 'created-then-edited.ts',
      action: 'delete',
      status: 'ready',
      afterText: null,
    })

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied).toEqual({
      status: 'applied',
      revertedFiles: [],
      deletedFiles: ['created-then-edited.ts'],
      restoredFiles: [],
    })
    expect(await exists(file)).toBe(false)
  })

  it('losslessly undoes large edits produced by agy inWholeFile and Codex/OpenCode/Pi diffHunks', async () => {
    const root = await makeWorkspace()
    const fileAgy = path.join(root, 'agy-large.ts')
    const fileCodex = path.join(root, 'codex-hunks.ts')

    const originalAgy = `${Array.from(
      { length: 650 },
      (_, i) => `export const agy_${i + 1} = ${i + 1};`,
    ).join('\n')}\n`
    const target = 'export const agy_420 = 420;'
    const replacement = 'export const agy_420 = 42000;'
    const editedAgy = originalAgy.replace(target, replacement)

    const agyUpdate = await inWholeFile(
      {
        sessionUpdate: 'tool_call',
        toolCallId: 'agy-edit',
        kind: 'edit',
        status: 'pending',
        title: 'Edit agy-large.ts',
        name: 'edit_file',
        rawInput: { Path: fileAgy, Target: target, Replacement: replacement },
        content: [{ type: 'diff', path: fileAgy, oldText: target, newText: replacement }],
      } as acp.ToolCallUpdate,
      async () => originalAgy,
    )
    const agyDiff = toolContent(agyUpdate.content![0]!) as DiffContent
    expect(agyDiff.oldStart).toBeGreaterThan(410)
    expect(agyDiff.oldText!.length + agyDiff.newText.length).toBeLessThan(1024)

    const originalCodex = 'line 1\nline 2\nline 3\nline 4\nline 5\nline 6\n'
    const editedCodex = 'line 1\nline TWO\nline 3\nline 4\nline 5\nline SIX\n'
    const parsedHunks = diffHunks(
      '@@ -1,3 +1,3 @@\n line 1\n-line 2\n+line TWO\n line 3\n@@ -5,2 +5,2 @@\n line 5\n-line 6\n+line SIX\n',
    )!
    expect(parsedHunks.map((h) => h.oldStart)).toEqual([1, 5])
    const codexDiffs: DiffContent[] = parsedHunks.map((h) => ({
      type: 'diff',
      path: fileCodex,
      ...h,
    }))

    await writeFile(fileAgy, editedAgy, 'utf8')
    await writeFile(fileCodex, editedCodex, 'utf8')

    const entries = [
      tool({ id: 't-agy', content: [agyDiff] }),
      tool({ id: 't-codex', content: codexDiffs }),
    ]
    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('applied')
    expect(await readFile(fileAgy, 'utf8')).toBe(originalAgy)
    expect(await readFile(fileCodex, 'utf8')).toBe(originalCodex)
  })
})

describe('turn-undo engine TOCTOU digest revalidation (#6333)', () => {
  it('aborts replacement and returns stale when the target file mutates after diffFileDigests', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'edited.ts')
    await writeFile(file, 'after-turn\n', 'utf8')

    const entries = [
      tool({
        id: 't-edit',
        content: [{ type: 'diff', path: file, oldText: 'before-turn\n', newText: 'after-turn\n' }],
      }),
    ]
    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
      beforeWrite: (relative) => {
        if (relative === 'edited.ts') {
          writeFileSync(file, 'concurrent-newer-edit\n', 'utf8')
        }
      },
    })

    expect(result.status).toBe('stale')
    if (result.status !== 'stale') throw new Error('expected stale result')
    expect(result.changedPaths).toEqual(['edited.ts'])
    expect(result.preview.canApply).toBe(false)
    expect(await readFile(file, 'utf8')).toBe('concurrent-newer-edit\n')
  })

  it('aborts deletion and returns stale when a created file mutates after diffFileDigests', async () => {
    const root = await makeWorkspace()
    const created = path.join(root, 'created.ts')
    await writeFile(created, 'created-in-turn\n', 'utf8')

    const entries = [
      tool({
        id: 't-create',
        content: [{ type: 'diff', path: created, oldText: null, newText: 'created-in-turn\n' }],
      }),
    ]
    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
      beforeWrite: (relative) => {
        if (relative === 'created.ts') {
          writeFileSync(created, 'created-in-turn\nuser-appended\n', 'utf8')
        }
      },
    })

    expect(result.status).toBe('stale')
    if (result.status !== 'stale') throw new Error('expected stale result')
    expect(result.changedPaths).toEqual(['created.ts'])
    expect(result.preview.canApply).toBe(false)
    expect(await readFile(created, 'utf8')).toBe('created-in-turn\nuser-appended\n')
  })

  it('aborts restore and returns stale when a file appears at the deleted path mid-undo', async () => {
    const root = await makeWorkspace()
    const deleted = path.join(root, 'deleted.ts')

    const entries = [
      tool({
        id: 't-delete',
        toolKind: 'delete',
        content: [
          { type: 'diff', path: deleted, oldText: 'original-before-delete\n', newText: '' },
        ],
      }),
    ]
    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
      beforeWrite: (relative) => {
        if (relative === 'deleted.ts') {
          writeFileSync(deleted, 'newly-created-concurrently\n', 'utf8')
        }
      },
    })

    expect(result.status).toBe('stale')
    if (result.status !== 'stale') throw new Error('expected stale result')
    expect(result.changedPaths).toEqual(['deleted.ts'])
    expect(await readFile(deleted, 'utf8')).toBe('newly-created-concurrently\n')
  })

  it('rolls back earlier applied writes when a later file mutates mid-undo, preserving newer concurrent edits', async () => {
    const root = await makeWorkspace()
    const first = path.join(root, 'first.ts')
    const secondCreated = path.join(root, 'second.ts')
    const third = path.join(root, 'third.ts')
    await writeFile(first, 'first-after\n', 'utf8')
    await writeFile(secondCreated, 'second-created\n', 'utf8')
    await writeFile(third, 'third-after\n', 'utf8')

    const entries = [
      tool({
        id: 't-multi',
        content: [
          { type: 'diff', path: first, oldText: 'first-before\n', newText: 'first-after\n' },
          { type: 'diff', path: secondCreated, oldText: null, newText: 'second-created\n' },
          { type: 'diff', path: third, oldText: 'third-before\n', newText: 'third-after\n' },
        ],
      }),
    ]
    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
      beforeWrite: (relative) => {
        if (relative === 'third.ts') {
          writeFileSync(third, 'third-concurrent-edit\n', 'utf8')
        }
      },
    })

    expect(result.status).toBe('stale')
    if (result.status !== 'stale') throw new Error('expected stale result')
    expect(result.changedPaths).toEqual(['third.ts'])
    // Earlier applied files are rolled back cleanly; third.ts retains its concurrent edit.
    expect(await readFile(first, 'utf8')).toBe('first-after\n')
    expect(await readFile(secondCreated, 'utf8')).toBe('second-created\n')
    expect(await readFile(third, 'utf8')).toBe('third-concurrent-edit\n')
  })

  it('does not clobber unexpected external edits written to an already-reverted file during rollback', async () => {
    const root = await makeWorkspace()
    const first = path.join(root, 'first.ts')
    const second = path.join(root, 'second.ts')
    await writeFile(first, 'first-after\n', 'utf8')
    await writeFile(second, 'second-after\n', 'utf8')

    const entries = [
      tool({
        id: 't-conflict-rollback',
        content: [
          { type: 'diff', path: first, oldText: 'first-before\n', newText: 'first-after\n' },
          { type: 'diff', path: second, oldText: 'second-before\n', newText: 'second-after\n' },
        ],
      }),
    ]
    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
      beforeWrite: (relative) => {
        if (relative === 'second.ts') {
          // Simulate an external writer mutating both the already-reverted file and the next target.
          writeFileSync(first, 'first-external-newer\n', 'utf8')
          writeFileSync(second, 'second-external-newer\n', 'utf8')
        }
      },
    })

    expect(result.status).toBe('stale')
    if (result.status !== 'stale') throw new Error('expected stale result')
    expect(result.changedPaths).toEqual(['first.ts', 'second.ts'])
    expect(await readFile(first, 'utf8')).toBe('first-external-newer\n')
    expect(await readFile(second, 'utf8')).toBe('second-external-newer\n')
  })
})

describe('turn-undo engine in-place writes (#7597)', () => {
  it('writes growing, shrinking, empty, and empty-to-non-empty payloads across hardlinks while preserving inode and nlink', async () => {
    const root = await makeWorkspace()
    const pathA = path.join(root, 'a.ts')
    const pathB = path.join(root, 'b.ts')
    await writeFile(pathA, 'old', 'utf8')
    await link(pathA, pathB)

    const beforeStatA = await stat(pathA)
    const beforeStatB = await stat(pathB)
    expect(beforeStatA.ino).toBe(beforeStatB.ino)
    expect(beforeStatA.nlink).toBe(2)

    // 1. Short -> long overwrite preserves inode and updates sibling hardlink.
    const growFromShort = [
      tool({
        id: 't-grow-short',
        content: [{ type: 'diff', path: pathA, oldText: 'abcdefgh', newText: 'old' }],
      }),
    ]
    const preview1 = await previewTurnUndo({
      workRoot: root,
      entries: growFromShort,
      platform: process.platform,
    })
    expect(preview1.canApply).toBe(true)
    const result1 = await applyTurnUndo({
      workRoot: root,
      entries: growFromShort,
      expectedDigests: preview1.fileDigests,
      platform: process.platform,
    })
    expect(result1).toEqual({
      status: 'applied',
      revertedFiles: ['a.ts'],
      deletedFiles: [],
      restoredFiles: [],
    })
    expect(await readFile(pathA, 'utf8')).toBe('abcdefgh')
    expect(await readFile(pathB, 'utf8')).toBe('abcdefgh')
    expect((await stat(pathA)).ino).toBe(beforeStatA.ino)
    expect((await stat(pathB)).ino).toBe(beforeStatA.ino)
    expect((await stat(pathA)).nlink).toBe(2)

    // 2. Long -> short overwrite trims trailing bytes in place.
    const shrinkEntries = [
      tool({
        id: 't-shrink',
        content: [{ type: 'diff', path: pathA, oldText: 'xy\n', newText: 'abcdefgh' }],
      }),
    ]
    const shrinkPreview = await previewTurnUndo({
      workRoot: root,
      entries: shrinkEntries,
      platform: process.platform,
    })
    const shrinkResult = await applyTurnUndo({
      workRoot: root,
      entries: shrinkEntries,
      expectedDigests: shrinkPreview.fileDigests,
      platform: process.platform,
    })
    expect(shrinkResult.status).toBe('applied')
    expect(await readFile(pathA, 'utf8')).toBe('xy\n')
    expect(await readFile(pathB, 'utf8')).toBe('xy\n')
    expect((await stat(pathA)).ino).toBe(beforeStatA.ino)
    expect((await stat(pathB)).ino).toBe(beforeStatA.ino)

    // 3. Non-empty -> empty.
    const emptyEntries = [
      tool({
        id: 't-empty',
        content: [{ type: 'diff', path: pathA, oldText: '', newText: 'xy\n' }],
      }),
    ]
    const emptyPreview = await previewTurnUndo({
      workRoot: root,
      entries: emptyEntries,
      platform: process.platform,
    })
    const emptyResult = await applyTurnUndo({
      workRoot: root,
      entries: emptyEntries,
      expectedDigests: emptyPreview.fileDigests,
      platform: process.platform,
    })
    expect(emptyResult.status).toBe('applied')
    expect(await readFile(pathA, 'utf8')).toBe('')
    expect(await readFile(pathB, 'utf8')).toBe('')
    expect((await stat(pathA)).ino).toBe(beforeStatA.ino)
    expect((await stat(pathB)).ino).toBe(beforeStatA.ino)

    // 4. Empty -> non-empty.
    const growEntries = [
      tool({
        id: 't-grow',
        content: [{ type: 'diff', path: pathA, oldText: 'restored-body\n', newText: '' }],
      }),
    ]
    const growPreview = await previewTurnUndo({
      workRoot: root,
      entries: growEntries,
      platform: process.platform,
    })
    const growResult = await applyTurnUndo({
      workRoot: root,
      entries: growEntries,
      expectedDigests: growPreview.fileDigests,
      platform: process.platform,
    })
    expect(growResult.status).toBe('applied')
    expect(await readFile(pathA, 'utf8')).toBe('restored-body\n')
    expect(await readFile(pathB, 'utf8')).toBe('restored-body\n')
    expect((await stat(pathA)).ino).toBe(beforeStatA.ino)
    expect((await stat(pathB)).ino).toBe(beforeStatA.ino)
    expect((await stat(pathA)).nlink).toBe(2)
  })

  it('rolls back earlier applied hardlinked files on mid-write failure without breaking hardlinks', async () => {
    const root = await makeWorkspace()
    const firstA = path.join(root, 'first-a.ts')
    const firstB = path.join(root, 'first-b.ts')
    const secondA = path.join(root, 'second-a.ts')
    const secondB = path.join(root, 'second-b.ts')
    await writeFile(firstA, 'first-after\n', 'utf8')
    await link(firstA, firstB)
    await writeFile(secondA, 'second-after-original\n', 'utf8')
    await link(secondA, secondB)

    const firstIno = (await stat(firstA)).ino
    const secondIno = (await stat(secondA)).ino

    const entries = [
      tool({
        id: 't-multi-inplace',
        content: [
          { type: 'diff', path: firstA, oldText: 'first-before\n', newText: 'first-after\n' },
          {
            type: 'diff',
            path: secondA,
            oldText: 'second-before\n',
            newText: 'second-after-original\n',
          },
        ],
      }),
    ]
    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(true)

    await expect(
      applyTurnUndo({
        workRoot: root,
        entries,
        expectedDigests: preview.fileDigests,
        platform: process.platform,
        beforeWrite: (relative) => {
          if (relative === 'second-a.ts') throw new Error('Simulated ENOSPC')
        },
      }),
    ).rejects.toThrow('Simulated ENOSPC')

    expect(await readFile(firstA, 'utf8')).toBe('first-after\n')
    expect(await readFile(firstB, 'utf8')).toBe('first-after\n')
    expect(await readFile(secondA, 'utf8')).toBe('second-after-original\n')
    expect(await readFile(secondB, 'utf8')).toBe('second-after-original\n')
    expect((await stat(firstA)).ino).toBe(firstIno)
    expect((await stat(firstB)).ino).toBe(firstIno)
    expect((await stat(secondA)).ino).toBe(secondIno)
    expect((await stat(secondB)).ino).toBe(secondIno)

    const retried = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(retried.status).toBe('applied')
    expect(await readFile(firstA, 'utf8')).toBe('first-before\n')
    expect(await readFile(firstB, 'utf8')).toBe('first-before\n')
    expect(await readFile(secondA, 'utf8')).toBe('second-before\n')
    expect(await readFile(secondB, 'utf8')).toBe('second-before\n')
    expect((await stat(firstA)).ino).toBe(firstIno)
    expect((await stat(secondA)).ino).toBe(secondIno)
  })

  it('reports binary, invalid UTF-8, too_large, directory_in_way, and missing workspace errors cleanly', async () => {
    const root = await makeWorkspace()
    const binFile = path.join(root, 'bin.dat')
    const invalidUtf8 = path.join(root, 'invalid.txt')
    const bigFile = path.join(root, 'big.txt')
    const dirPath = path.join(root, 'dir-in-way')
    await writeFile(binFile, Buffer.from([0x61, 0x00, 0x62]))
    await writeFile(invalidUtf8, Buffer.from([0x61, 0xff, 0x62]))
    await writeFile(bigFile, '0123456789abcdef0123', 'utf8')
    await mkdir(dirPath)

    const entries = [
      tool({
        id: 't-guards',
        content: [
          { type: 'diff', path: binFile, oldText: 'a', newText: 'b' },
          { type: 'diff', path: invalidUtf8, oldText: 'a', newText: 'b' },
          { type: 'diff', path: bigFile, oldText: 'a', newText: 'b' },
          { type: 'diff', path: dirPath, oldText: 'a', newText: 'b' },
        ],
      }),
    ]
    const preview = await previewTurnUndo({
      workRoot: root,
      entries,
      platform: process.platform,
      maxBytes: 16,
    })
    expect(preview.canApply).toBe(false)
    expect(preview.affectedFiles.map((f) => [f.path, f.status, f.reason])).toEqual([
      ['bin.dat', 'unsupported', 'binary_or_unreadable'],
      ['invalid.txt', 'unsupported', 'binary_or_unreadable'],
      ['big.txt', 'unsupported', 'too_large'],
      ['dir-in-way', 'conflict', 'directory_in_way'],
    ])
    expect(preview.fileDigests[0]?.sha256).toEqual(expect.any(String))
    expect(preview.fileDigests[2]).toMatchObject({
      path: 'big.txt',
      exists: true,
      sha256: null,
      size: 20,
    })

    // Missing workspace root must surface ENOENT for SessionManager error mapping.
    await expect(
      previewTurnUndo({
        workRoot: path.join(root, 'missing-workspace'),
        entries: [],
        platform: process.platform,
      }),
    ).rejects.toMatchObject({ code: 'ENOENT' })
  })
})

describe('turn-undo engine non-diff edit planning (#7768)', () => {
  it('blocks undo when a non-diff edit precedes a diff edit on the same file', async () => {
    const root = await makeWorkspace()
    const file = path.join(root, 'same.ts')
    await writeFile(file, 'export const v = 3\n', 'utf8')

    const entries = [
      tool({
        id: 't-nondiff',
        toolKind: 'edit',
        locations: [{ path: file }],
        content: [],
      }),
      tool({
        id: 't-diff',
        toolKind: 'edit',
        content: [
          {
            type: 'diff',
            path: 'same.ts',
            oldText: 'export const v = 2',
            newText: 'export const v = 3',
          },
        ],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(false)
    expect(preview.affectedFiles).toHaveLength(1)
    expect(preview.affectedFiles[0]).toMatchObject({
      path: 'same.ts',
      action: 'revert',
      status: 'unsupported',
      reason: 'missing_before_snapshot',
      beforeText: 'export const v = 3\n',
      afterText: null,
      editCount: 2,
    })
    expect(preview.conflicts).toEqual([{ path: 'same.ts', reason: 'missing_before_snapshot' }])

    const result = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(result.status).toBe('conflict')
    expect(await readFile(file, 'utf8')).toBe('export const v = 3\n')

    // Even if disk content diverged later, the file still reports the permanent missing-snapshot limitation.
    await writeFile(file, 'export const v = 4\n', 'utf8')
    const laterPreview = await previewTurnUndo({
      workRoot: root,
      entries,
      platform: process.platform,
    })
    expect(laterPreview.canApply).toBe(false)
    expect(laterPreview.affectedFiles[0]).toMatchObject({
      path: 'same.ts',
      action: 'revert',
      status: 'unsupported',
      reason: 'missing_before_snapshot',
    })
    expect(laterPreview.conflicts).toEqual([{ path: 'same.ts', reason: 'missing_before_snapshot' }])
  })

  it('blocks undo across files when a turn mixes diff edits and non-diff edits in either order', async () => {
    const root = await makeWorkspace()
    const fileA = path.join(root, 'a.ts')
    const fileB = path.join(root, 'b.ts')
    await writeFile(fileA, 'export const a = 2\n', 'utf8')
    await writeFile(fileB, 'export const b = 2\n', 'utf8')

    const diffEntry = tool({
      id: 't-diff-a',
      toolKind: 'edit',
      content: [
        { type: 'diff', path: fileA, oldText: 'export const a = 1', newText: 'export const a = 2' },
      ],
    })
    const nonDiffEntry = tool({
      id: 't-nondiff-b',
      toolKind: 'edit',
      locations: [{ path: fileB }],
      content: [],
    })

    // Order 1: diff edit on A, then non-diff edit on B.
    const diffFirst = await previewTurnUndo({
      workRoot: root,
      entries: [diffEntry, nonDiffEntry],
      platform: process.platform,
    })
    expect(diffFirst.canApply).toBe(false)
    expect(diffFirst.affectedFiles.map((f) => [f.path, f.status, f.reason])).toEqual([
      ['a.ts', 'ready', undefined],
      ['b.ts', 'unsupported', 'missing_before_snapshot'],
    ])
    expect(diffFirst.conflicts).toEqual([{ path: 'b.ts', reason: 'missing_before_snapshot' }])

    const applyDiffFirst = await applyTurnUndo({
      workRoot: root,
      entries: [diffEntry, nonDiffEntry],
      expectedDigests: diffFirst.fileDigests,
      platform: process.platform,
    })
    expect(applyDiffFirst.status).toBe('conflict')
    expect(await readFile(fileA, 'utf8')).toBe('export const a = 2\n')
    expect(await readFile(fileB, 'utf8')).toBe('export const b = 2\n')

    // Order 2: non-diff edit on B, then diff edit on A.
    const nonDiffFirst = await previewTurnUndo({
      workRoot: root,
      entries: [nonDiffEntry, diffEntry],
      platform: process.platform,
    })
    expect(nonDiffFirst.canApply).toBe(false)
    expect(nonDiffFirst.affectedFiles.map((f) => [f.path, f.status, f.reason])).toEqual([
      ['b.ts', 'unsupported', 'missing_before_snapshot'],
      ['a.ts', 'ready', undefined],
    ])
    expect(nonDiffFirst.conflicts).toEqual([{ path: 'b.ts', reason: 'missing_before_snapshot' }])

    const applyNonDiffFirst = await applyTurnUndo({
      workRoot: root,
      entries: [nonDiffEntry, diffEntry],
      expectedDigests: nonDiffFirst.fileDigests,
      platform: process.platform,
    })
    expect(applyNonDiffFirst.status).toBe('conflict')
    expect(await readFile(fileA, 'utf8')).toBe('export const a = 2\n')
    expect(await readFile(fileB, 'utf8')).toBe('export const b = 2\n')
  })

  it('records pure non-diff edits as unsupported and deduplicates repeated locations per entry', async () => {
    const root = await makeWorkspace()
    const notebook = path.join(root, 'analysis.ipynb')
    await writeFile(notebook, '{"cells":[]}\n', 'utf8')

    const entries = [
      tool({
        id: 't-notebook',
        toolKind: 'edit',
        locations: [
          { path: notebook, line: 1 },
          { path: 'analysis.ipynb', line: 10 },
        ],
        content: [],
      }),
    ]

    const collected = collectTurnFileOps(entries, root, process.platform)
    expect(collected).toHaveLength(1)
    expect(collected[0]?.ops).toEqual([{ kind: 'unsupported', reason: 'missing_before_snapshot' }])

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(false)
    expect(preview.affectedFiles).toHaveLength(1)
    expect(preview.affectedFiles[0]).toMatchObject({
      path: 'analysis.ipynb',
      action: 'revert',
      status: 'unsupported',
      reason: 'missing_before_snapshot',
      editCount: 1,
    })
    expect(preview.conflicts).toEqual([
      { path: 'analysis.ipynb', reason: 'missing_before_snapshot' },
    ])

    const applied = await applyTurnUndo({
      workRoot: root,
      entries,
      expectedDigests: preview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('conflict')
    expect(await readFile(notebook, 'utf8')).toBe('{"cells":[]}\n')
  })

  it('preserves chronological action inference when a non-diff edit precedes create or delete diffs', async () => {
    const root = await makeWorkspace()
    const overwritten = path.join(root, 'overwritten.ts')
    const removed = path.join(root, 'removed.ts')
    await writeFile(overwritten, 'rewritten\n', 'utf8')

    const entries = [
      tool({
        id: 't-nondiff-1',
        toolKind: 'edit',
        locations: [{ path: overwritten }],
        content: [],
      }),
      tool({
        id: 't-write-1',
        toolKind: 'edit',
        content: [{ type: 'diff', path: overwritten, oldText: null, newText: 'rewritten\n' }],
      }),
      tool({
        id: 't-nondiff-2',
        toolKind: 'edit',
        locations: [{ path: removed }],
        content: [],
      }),
      tool({
        id: 't-delete-2',
        toolKind: 'delete',
        content: [{ type: 'diff', path: removed, oldText: 'before-delete\n', newText: '' }],
      }),
    ]

    const preview = await previewTurnUndo({ workRoot: root, entries, platform: process.platform })
    expect(preview.canApply).toBe(false)
    expect(preview.affectedFiles.map((f) => [f.path, f.action, f.status, f.reason])).toEqual([
      ['overwritten.ts', 'revert', 'unsupported', 'missing_before_snapshot'],
      ['removed.ts', 'restore', 'unsupported', 'missing_before_snapshot'],
    ])
  })

  it('ignores non-completed non-diff edits and attributes multi-root or out-of-workspace non-diff edits', async () => {
    const primary = await makeWorkspace()
    const externalRepo = await makeWorkspace()
    const fileA = path.join(primary, 'a.ts')
    const extB = path.join(externalRepo, 'b.ts')
    await writeFile(fileA, 'export const a = 2\n', 'utf8')
    await writeFile(extB, 'export const b = 2\n', 'utf8')

    // Failed non-diff edit should not block a clean diff edit.
    const failedEntries = [
      tool({
        id: 't-failed',
        toolKind: 'edit',
        status: 'failed',
        locations: [{ path: extB }],
        content: [],
      }),
      tool({
        id: 't-clean',
        toolKind: 'edit',
        content: [
          {
            type: 'diff',
            path: fileA,
            oldText: 'export const a = 1',
            newText: 'export const a = 2',
          },
        ],
      }),
    ]
    const cleanPreview = await previewTurnUndo({
      workRoot: primary,
      additionalRoots: [externalRepo],
      entries: failedEntries,
      platform: process.platform,
    })
    expect(cleanPreview.canApply).toBe(true)
    expect(cleanPreview.affectedFiles.map((f) => f.path)).toEqual(['a.ts'])

    // Completed non-diff edit in an external root plus an outside-workspace path both block undo.
    const mixedEntries = [
      tool({
        id: 't-ext-nondiff',
        toolKind: 'edit',
        locations: [{ path: extB }, { path: '../outside.ts' }],
        content: [],
      }),
      tool({
        id: 't-clean-2',
        toolKind: 'edit',
        content: [
          {
            type: 'diff',
            path: fileA,
            oldText: 'export const a = 1',
            newText: 'export const a = 2',
          },
        ],
      }),
    ]
    const mixedPreview = await previewTurnUndo({
      workRoot: primary,
      additionalRoots: [externalRepo],
      entries: mixedEntries,
      platform: process.platform,
    })
    expect(mixedPreview.canApply).toBe(false)
    expect(mixedPreview.conflicts).toEqual([
      {
        path: `${path.basename(externalRepo)}/b.ts`,
        rootPath: externalRepo,
        rootName: path.basename(externalRepo),
        reason: 'missing_before_snapshot',
      },
      { path: '../outside.ts', reason: 'outside_workspace' },
    ])
    expect(mixedPreview.roots).toEqual([
      {
        rootPath: externalRepo,
        rootName: path.basename(externalRepo),
        fileCount: 1,
        conflictCount: 1,
      },
      {
        rootPath: primary,
        rootName: path.basename(primary),
        fileCount: 1,
        conflictCount: 0,
      },
    ])

    const applied = await applyTurnUndo({
      workRoot: primary,
      additionalRoots: [externalRepo],
      entries: mixedEntries,
      expectedDigests: mixedPreview.fileDigests,
      platform: process.platform,
    })
    expect(applied.status).toBe('conflict')
    expect(await readFile(fileA, 'utf8')).toBe('export const a = 2\n')
    expect(await readFile(extB, 'utf8')).toBe('export const b = 2\n')
  })
})
