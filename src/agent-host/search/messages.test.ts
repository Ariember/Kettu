import { describe, expect, it } from 'vitest'
import type { ToolContent, ToolEntry } from '@shared/thread'
import { indexedMessage, isGlobalToolCard, MAX_ORDINARY_TOOL_CHARS, messageText } from './messages'
import {
  extractMessageDiffLines,
  extractStructuredMessageDiffLines,
  resolveNativeMessageDiffKernel,
  type NativeMessageDiffKernel,
} from './native-diff'

function makeTool(content: ToolContent[], overrides: Partial<ToolEntry> = {}): ToolEntry {
  return {
    kind: 'tool',
    id: 'tool-1',
    title: 'Edit file',
    toolKind: 'edit',
    status: 'completed',
    content,
    locations: [],
    permission: null,
    permissionResult: null,
    ...overrides,
  }
}

describe('search message diff extraction', () => {
  it('extracts only changed lines for unstructured diffs and prioritizes them over rawInput', () => {
    const unchanged = Array.from({ length: 200 }, (_, i) => `const unchanged_${i} = ${i};`)
    const before = [...unchanged, 'const target = "BEFORE_MARKER";', ...unchanged].join('\n')
    const after = [...unchanged, 'const target = "AFTER_MARKER";', ...unchanged].join('\n')
    const entry = makeTool(
      [{ type: 'diff', path: '/repo/src/app.ts', oldText: before, newText: after }],
      { rawInput: JSON.stringify({ file: 'filler '.repeat(1_000) }) },
    )

    const text = messageText(entry)
    expect(text.length).toBeLessThanOrEqual(MAX_ORDINARY_TOOL_CHARS)
    expect(text).toContain('/repo/src/app.ts')
    expect(text).toContain('BEFORE_MARKER')
    expect(text).toContain('AFTER_MARKER')
    expect(text).not.toContain('unchanged_0')
  })

  it('balances truncation across removed and added lines and degrades past Myers edit distance', () => {
    // 300 changed lines exceed the 256-edit Myers cap and exercise the frequency fallback.
    const removed = Array.from({ length: 300 }, (_, i) => `REMOVED_ROW_${i}_${'x'.repeat(24)}`)
    const shared = Array.from({ length: 50 }, (_, i) => `SHARED_ROW_${i}`)
    const added = ['ADDED_SINGLE_NEEDLE']
    const entry = makeTool([
      {
        type: 'diff',
        path: '/repo/large.ts',
        oldText: [...shared, ...removed].join('\n'),
        newText: [...shared, ...added].join('\n'),
      },
    ])

    const text = messageText(entry)
    expect(text.length).toBeLessThanOrEqual(MAX_ORDINARY_TOOL_CHARS)
    expect(text).toContain('REMOVED_ROW_0_')
    expect(text).toContain('ADDED_SINGLE_NEEDLE')
    expect(text).not.toContain('SHARED_ROW_0')
  })

  it('extracts structured multi-hunk and single-hunk diffs without indexing unchanged context', () => {
    const multiHunk = makeTool([
      {
        type: 'diff',
        path: '/repo/multi.ts',
        oldText: '',
        newText: '',
        hunks: [
          {
            oldStart: 10,
            newStart: 10,
            oldText: 'ctx_top\nOLD_HUNK_ONE\nctx_mid\n',
            newText: 'ctx_top\nNEW_HUNK_ONE\nctx_mid\n',
          },
          {
            oldStart: 90,
            newStart: 90,
            oldText: 'ctx_bottom_a\nOLD_HUNK_TWO\nctx_bottom_b',
            newText: 'ctx_bottom_a\nNEW_HUNK_TWO\nctx_bottom_b',
            atEnd: true,
          },
        ],
      },
    ])

    const multiText = messageText(multiHunk)
    expect(multiText).toContain('/repo/multi.ts')
    expect(multiText).toContain('OLD_HUNK_ONE')
    expect(multiText).toContain('NEW_HUNK_ONE')
    expect(multiText).toContain('OLD_HUNK_TWO')
    expect(multiText).toContain('NEW_HUNK_TWO')
    expect(multiText).not.toContain('ctx_top')
    expect(multiText).not.toContain('ctx_bottom_a')

    const singleHunk = makeTool([
      {
        type: 'diff',
        path: '/repo/single.ts',
        oldStart: 20,
        newStart: 20,
        oldText: 'keep_before\nSINGLE_OLD\nkeep_after\n',
        newText: 'keep_before\nSINGLE_NEW\nkeep_after\n',
      },
    ])

    const singleText = messageText(singleHunk)
    expect(singleText).toContain('SINGLE_OLD')
    expect(singleText).toContain('SINGLE_NEW')
    expect(singleText).not.toContain('keep_before')
  })

  it('aligns CRLF normalization, JS trim whitespace, and UTF-16 surrogate boundaries', () => {
    expect(extractMessageDiffLines('a\r\nb\r\n', 'a\nb\n', 128)).toEqual([])
    expect(extractMessageDiffLines('\uFEFF old_bom \n', '\u3000new_wide\u00A0\n', 128)).toEqual([
      'old_bom',
      'new_wide',
    ])

    // Surrogate pairs count as 2 UTF-16 code units and must stay well-formed when truncated.
    const truncated = extractMessageDiffLines('a\u{1F600}b', 'c\u{1F600}d', 5)
    expect(truncated).toEqual(['a', 'c'])
    expect(truncated.join('\n').length).toBeLessThanOrEqual(5)
    expect(truncated.join('\n').isWellFormed()).toBe(true)

    expect(
      extractMessageDiffLines('dup\nkeep_old', 'dup\nkeep_new', 128, new Set(['keep_old'])),
    ).toEqual(['keep_new'])
    expect(extractMessageDiffLines('a', 'b', 0)).toEqual([])
    expect(extractStructuredMessageDiffLines([], 128)).toEqual([])
  })

  it('preserves non-diff card semantics, created-file diffs, and completed artifact writes', () => {
    const planCard = makeTool(
      [
        { type: 'markdown', markdown: 'PLAN_BODY_MARKER' },
        { type: 'diff', path: '/repo/ignored.ts', oldText: 'DIFF_OLD', newText: 'DIFF_NEW' },
      ],
      { title: 'Plan', planVersion: 1 },
    )
    expect(isGlobalToolCard(planCard)).toBe(true)
    const planRow = indexedMessage(0, planCard)
    expect(planRow).toEqual({ pos: 0, entryId: 'tool-1', role: 'agent', text: 'PLAN_BODY_MARKER' })

    const created = makeTool([
      { type: 'diff', path: '/repo/created.ts', oldText: null, newText: 'CREATED_FILE_BODY' },
    ])
    const createdRow = indexedMessage(1, created)
    expect(createdRow?.global).toBe(false)
    expect(createdRow?.text).toContain('/repo/created.ts')
    expect(createdRow?.text).toContain('CREATED_FILE_BODY')

    const artifactWrite = makeTool([], { title: 'update_artifact', status: 'completed' })
    expect(indexedMessage(2, artifactWrite)).toBeNull()
  })

  it('fails loudly when the native kernel binding is missing instead of falling back in TS', () => {
    expect(() => resolveNativeMessageDiffKernel({} as NativeMessageDiffKernel)).toThrow(
      /message diff extraction/i,
    )
  })
})
