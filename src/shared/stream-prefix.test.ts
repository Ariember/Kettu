import { describe, expect, it } from 'vitest'
import { isAppendOnlyTransition, resolveSmoothStreamSync } from './stream-prefix'
import {
  applyPatches,
  entryTextLineage,
  type SessionView,
  type ThreadEntry,
  type ThreadState,
} from './thread'

function makeThread(entry: ThreadEntry): ThreadState {
  const session: SessionView = {
    id: 's1',
    agentId: 'fake-agent',
    projectPath: '/tmp/proj',
    acpSessionId: 'acp-1',
    title: null,
    status: 'running',
    config: [],
    commands: [],
    usage: null,
    error: null,
    turnStartedAt: null,
    turnStartUsed: null,
    createdAt: 1,
    updatedAt: 1,
    parentId: null,
    origin: 'user',
    subagent: null,
    routine: null,
    queue: [],
    queuePaused: false,
  }
  return {
    session,
    order: [entry.id],
    byId: {
      [entry.id]: entry,
    },
  }
}

describe('isAppendOnlyTransition and entryTextLineage', () => {
  it('does not trust a shared prefix after a snapshot forks', () => {
    const initial = makeThread({
      kind: 'agent',
      id: 'e1',
      markdown: 'prefix',
      attachments: [],
      streaming: true,
    })
    const append = (text: string) =>
      applyPatches(initial, [{ op: 'entry.appendText', id: 'e1', text }]).byId['e1']!
    const left = entryTextLineage(append('a'))
    const right = entryTextLineage(append('b and more'))
    expect(isAppendOnlyTransition('prefixa', 'prefixb and more', left, right)).toBe(false)
  })

  it('accepts pure appends and rejects truncations and same-length or longer mid-text rewrites without lineage', () => {
    const base = 'a'.repeat(20_000)
    expect(isAppendOnlyTransition('', 'hello')).toBe(true)
    expect(isAppendOnlyTransition(base, base)).toBe(true)
    expect(isAppendOnlyTransition(base, base + ' tail')).toBe(true)
    expect(isAppendOnlyTransition(base, base.slice(0, -1))).toBe(false)

    // Mid-text mutations outside head/tail/quarter regions must never be treated as appends.
    for (const pos of [333, 1_234, 7_777, 13_579, 18_888]) {
      const sameLen = base.slice(0, pos) + 'Z' + base.slice(pos + 1)
      const longer = sameLen + ' appended suffix'
      expect(isAppendOnlyTransition(base, sameLen)).toBe(false)
      expect(isAppendOnlyTransition(base, longer)).toBe(false)
    }
  })

  it('preserves lineage across entry.appendText and non-text entry.update, and breaks it on mid-text rewrites', () => {
    const initial = makeThread({
      kind: 'agent',
      id: 'e1',
      markdown: 'a'.repeat(20_000),
      attachments: [],
      streaming: true,
    })
    const firstEntry = initial.byId['e1']!
    const l0 = entryTextLineage(firstEntry)

    const appended = applyPatches(initial, [{ op: 'entry.appendText', id: 'e1', text: ' more' }])
    const appendedEntry = appended.byId['e1']! as Extract<ThreadEntry, { kind: 'agent' }>
    const l1 = entryTextLineage(appendedEntry)
    expect(l1).toBe(l0)
    expect(
      isAppendOnlyTransition(
        (firstEntry as Extract<ThreadEntry, { kind: 'agent' }>).markdown,
        appendedEntry.markdown,
        l0,
        l1,
      ),
    ).toBe(true)

    // Ending stream without altering text keeps lineage so the smooth tail finishes naturally.
    const finished = applyPatches(appended, [
      { op: 'entry.update', id: 'e1', changes: { streaming: false } },
    ])
    expect(entryTextLineage(finished.byId['e1']!)).toBe(l0)

    // Same-length and longer mid-text rewrites via entry.update break lineage and force sync.
    const prevText = appendedEntry.markdown
    const sameLenEdit = prevText.slice(0, 7_777) + 'X' + prevText.slice(7_778)
    const editedSameLen = applyPatches(appended, [
      { op: 'entry.update', id: 'e1', changes: { markdown: sameLenEdit } },
    ])
    const lSame = entryTextLineage(editedSameLen.byId['e1']!)
    expect(lSame).not.toBe(l1)
    expect(isAppendOnlyTransition(prevText, sameLenEdit, l1, lSame)).toBe(false)

    const longerEdit = sameLenEdit + ' extra tail'
    const editedLonger = applyPatches(appended, [
      { op: 'entry.update', id: 'e1', changes: { markdown: longerEdit } },
    ])
    const lLonger = entryTextLineage(editedLonger.byId['e1']!)
    expect(lLonger).not.toBe(l1)
    expect(isAppendOnlyTransition(prevText, longerEdit, l1, lLonger)).toBe(false)
  })

  it('tracks lineage for thought and compaction entries across appendText and update', () => {
    const thought = makeThread({
      kind: 'thought',
      id: 't1',
      markdown: 'thinking',
      streaming: true,
    })
    const tl0 = entryTextLineage(thought.byId['t1']!)
    const thoughtAppended = applyPatches(thought, [
      { op: 'entry.appendText', id: 't1', text: ' more' },
    ])
    expect(entryTextLineage(thoughtAppended.byId['t1']!)).toBe(tl0)
    const thoughtDone = applyPatches(thoughtAppended, [
      { op: 'entry.update', id: 't1', changes: { streaming: false } },
    ])
    expect(entryTextLineage(thoughtDone.byId['t1']!)).toBe(tl0)
    const thoughtEdited = applyPatches(thoughtDone, [
      { op: 'entry.update', id: 't1', changes: { markdown: 'rewritten thought' } },
    ])
    expect(entryTextLineage(thoughtEdited.byId['t1']!)).not.toBe(tl0)

    const compaction = makeThread({
      kind: 'compaction',
      id: 'c1',
      status: 'in_progress',
      summary: 'summary',
    })
    const cl0 = entryTextLineage(compaction.byId['c1']!)
    const compactionAppended = applyPatches(compaction, [
      { op: 'entry.appendText', id: 'c1', text: ' continued' },
    ])
    expect(entryTextLineage(compactionAppended.byId['c1']!)).toBe(cl0)
    const compactionDone = applyPatches(compactionAppended, [
      { op: 'entry.update', id: 'c1', changes: { status: 'completed' } },
    ])
    expect(entryTextLineage(compactionDone.byId['c1']!)).toBe(cl0)
    const compactionEdited = applyPatches(compactionDone, [
      { op: 'entry.update', id: 'c1', changes: { summary: 'replaced summary' } },
    ])
    expect(entryTextLineage(compactionEdited.byId['c1']!)).not.toBe(cl0)
  })
})

describe('resolveSmoothStreamSync', () => {
  it('buffers pure appends while streaming and finishes draining when streaming stops', () => {
    const l = Symbol('lineage')
    const res1 = resolveSmoothStreamSync({
      prevTarget: 'hello',
      nextTarget: 'hello world',
      displayedLen: 5,
      streaming: true,
      bypassed: false,
      prevLineage: l,
      nextLineage: l,
    })
    expect(res1).toEqual({ isAppendOnly: true, syncImmediately: false, effectiveLen: 5 })

    // Streaming ends while still draining: keep draining smoothly instead of snapping.
    const res2 = resolveSmoothStreamSync({
      prevTarget: 'hello world',
      nextTarget: 'hello world',
      displayedLen: 8,
      streaming: false,
      bypassed: false,
      prevLineage: l,
      nextLineage: l,
    })
    expect(res2).toEqual({ isAppendOnly: true, syncImmediately: false, effectiveLen: 8 })
  })

  it('syncs immediately on mid-text rewrite, replay, truncation, or bypass', () => {
    const l1 = Symbol('l1')
    const l2 = Symbol('l2')
    const base = 'a'.repeat(10_000)
    const midEdit = base.slice(0, 3_456) + 'B' + base.slice(3_457) + ' extended'

    expect(
      resolveSmoothStreamSync({
        prevTarget: base,
        nextTarget: midEdit,
        displayedLen: 9_000,
        streaming: true,
        bypassed: false,
      }),
    ).toEqual({ isAppendOnly: false, syncImmediately: true, effectiveLen: midEdit.length })

    expect(
      resolveSmoothStreamSync({
        prevTarget: base,
        nextTarget: midEdit,
        displayedLen: 9_000,
        streaming: true,
        bypassed: false,
        prevLineage: l1,
        nextLineage: l2,
      }),
    ).toEqual({ isAppendOnly: false, syncImmediately: true, effectiveLen: midEdit.length })

    expect(
      resolveSmoothStreamSync({
        prevTarget: 'hello world',
        nextTarget: 'hello',
        displayedLen: 5,
        streaming: true,
        bypassed: false,
      }),
    ).toEqual({ isAppendOnly: false, syncImmediately: true, effectiveLen: 5 })

    expect(
      resolveSmoothStreamSync({
        prevTarget: 'hello',
        nextTarget: 'hello world',
        displayedLen: 5,
        streaming: true,
        bypassed: true,
      }),
    ).toEqual({ isAppendOnly: true, syncImmediately: true, effectiveLen: 11 })
  })
})
