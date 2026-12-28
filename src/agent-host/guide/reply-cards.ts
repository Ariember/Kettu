// Native inline reply cards instructions for coding agents.
// Covers the 19 built-in GPUI reply card kinds (including `table`, excluding `app` and Marketplace cards).

import type { ReplyCardMode } from '@shared/settings'

/** The 19 native built-in reply card kinds advertised to agents. */
export const NATIVE_REPLY_CARD_KINDS = [
  'chart',
  'stats',
  'usage',
  'points',
  'facts',
  'table',
  'links',
  'files',
  'timeline',
  'checks',
  'steps',
  'compare',
  'gallery',
  'code',
  'todo',
  'draft',
  'choice',
  'ask',
  'form',
] as const

const HEADER =
  'You can render native inline cards directly in your reply using a fenced `ui <kind>` code ' +
  'block: put optional `key: value` settings one per line first, followed by a Markdown table ' +
  '(or plain body for `code` and `draft`).'

const CARD_SPECS: readonly string[] = [
  'comparing three or more numbers or plotting a trend: `ui chart` (`kind:` bar, column, line, area, stacked, share, scatter; optional `unit:`, `base:`, `mark:`)',
  'highlighting two to four key metrics: `ui stats` (`Name | Value | Change`)',
  'showing quota, budget, or capacity usage: `ui usage` (`What | Used | Limit | Note`)',
  'listing takeaways, findings, or causes: `ui points` (`Point | Why | Figure`)',
  'summarizing key-value details for one item: `ui facts` (`Name | Value`)',
  'presenting sortable multi-column data: `ui table` (optional `bar:`, `fold:`, `status:`)',
  'collecting links, PRs, issues, or references: `ui links` (`Name | URL | State | Note`)',
  'reporting modified files and diff stats: `ui files` (`Path | +added -removed | Note`)',
  'laying out events in order or a schedule: `ui timeline` (`Time` or `09:00-10:00 | What | Detail | State`)',
  'reporting test, lint, CI, or review results: `ui checks` (`Name | State | Detail`)',
  'tracking multi-stage task progress: `ui steps` (`Step | State | Detail`)',
  'comparing options side by side or before/after: `ui compare` (optional `best:` for the recommended column)',
  'displaying generated or captured images: `ui gallery` (`File | Caption`)',
  'explaining a short code snippet: `ui code` (code with `// (1)` markers, then a `Mark | Note` table)',
  'listing follow-up actions for the user: `ui todo` (`What | How`, prefix shell commands with `$ `)',
  'providing ready-to-send text or email copy: `ui draft` (`to:`, `subject:`, then `---` and the body)',
  'offering mutually exclusive options to pick from: `ui choice` (`Option | Why | Cost`, optional `best:`)',
  'asking two or more structured questions at once: `ui ask` (`Question | Options (comma-separated) | Suggested`)',
  'exposing editable inputs or tunable values: `ui form` (`Name | Value | Unit`)',
]

const SAMPLE = `\`\`\`ui chart
title: Build time dropped by 60%
kind: bar
unit: s
base: Before
| Stage | Before | After |
|---|---|---|
| Compile | 42 | 17 |
\`\`\``

/** Builds the agent guide section describing the 19 built-in inline reply cards; empty when off. */
export function replyCardsPrompt(mode: ReplyCardMode): string {
  if (mode === 'off') return ''
  const when =
    mode === 'auto'
      ? 'Use a card without being asked when the reply fits one of these cases:'
      : 'Use a card only when the user asks for a card, chart, table, or visual layout and the reply fits one of these cases:'
  const rules =
    mode === 'auto'
      ? 'State the takeaway in `title:`. Skip cards for brief replies or a single number, and use at most two cards per reply.'
      : 'State the takeaway in `title:`.'
  const items = CARD_SPECS.map((entry) => `- ${entry}`).join('\n')
  return `${HEADER}\n${when}\n${items}\n${rules}\n\n${SAMPLE}`
}
