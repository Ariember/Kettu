import { describe, expect, it } from 'vitest'
import {
  OWNER,
  snapshotSentComments,
  type CommentAnchor,
  type CommentThread,
} from './artifact-comments'

const ANCHOR: CommentAnchor = {
  version: 1,
  path: 'index.html',
  page: null,
  offset: 12,
  tag: 'p',
  text: 'Heading',
  missing: false,
}

const T1 = 'thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
const T2 = 'thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'

function makeThread(id: string, comments: CommentThread['comments']): CommentThread {
  return {
    id,
    anchor: ANCHOR,
    comments,
    resolvedAt: null,
    sentAt: null,
    sentTo: null,
  }
}

describe('snapshotSentComments', () => {
  it('captures only unsent user comments with stable indices and timestamps', () => {
    const t1 = makeThread(T1, [
      { n: 0, author: { person: OWNER, session: null }, createdAt: 100, sentAt: 105, body: 'Old' },
      { n: 1, author: { person: OWNER, session: 's1' }, createdAt: 110, sentAt: null, body: 'Bot' },
      { n: 2, author: { person: OWNER, session: null }, createdAt: 120, sentAt: null, body: 'New' },
    ])
    const t2 = makeThread(T2, [
      {
        n: 0,
        author: { person: OWNER, session: null },
        createdAt: 90,
        sentAt: 95,
        body: 'Reopened',
      },
    ])

    expect(snapshotSentComments([t1, t1, t2])).toEqual([
      { threadId: T1, comments: [{ n: 2, createdAt: 120 }] },
      { threadId: T2, comments: [] },
    ])
  })

  it('returns undefined for legacy hosts that omit per-comment n indices', () => {
    const legacy = makeThread(T1, [
      {
        n: 0,
        author: { person: OWNER, session: null },
        createdAt: 100,
        sentAt: null,
        body: 'Legacy',
      },
    ])
    Reflect.deleteProperty(legacy.comments[0]!, 'n')
    expect(snapshotSentComments([legacy])).toBeUndefined()
  })
})
