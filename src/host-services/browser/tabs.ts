// Based on https://github.com/KettuAI/Kettu/blob/main/src/main/browser/tabs.ts (AGPL-3.0-only).

/** A tab as `browser_tabs` answers it. */
export interface ListedTab {
  index: number
  url: string
  title: string
  /** The agent's current tab, which its other tools act on. */
  current: boolean
  /** Released to save memory: selecting it loads it again. */
  released: boolean
  /** The agent opened it; one the user opened needs their allow. */
  yours: boolean
  /** The agent may act on it now. */
  usable: boolean
}

export function listTabs(
  tabs: readonly {
    id: string
    url: string | null
    title: string | null
    released: boolean
    by?: 'agent' | 'user'
    usable?: boolean
  }[],
  current: string | null,
): ListedTab[] {
  return tabs.map((tab, index) => ({
    index,
    url: tab.url ?? 'about:blank',
    title: tab.title ?? '',
    current: tab.id === current,
    released: tab.released,
    yours: tab.by !== 'user',
    usable: tab.usable ?? true,
  }))
}

/** The tabs as lines an agent reads, one per tab, the current one marked. */
export function tabsText(tabs: readonly ListedTab[]): string {
  if (tabs.length === 0) return 'The browser has no tabs. Open one with browser_navigate.'
  return tabs
    .map((tab) => {
      const marks = [
        tab.current ? '(current)' : '',
        tab.released ? '(released)' : '',
        tab.yours ? '' : tab.usable ? '(the user opened it)' : '(the user opened it; ask first)',
      ]
        .filter(Boolean)
        .join(' ')
      const title = tab.title ? ` "${tab.title}"` : ''
      return `- ${tab.index}:${marks ? ` ${marks}` : ''}${title} ${tab.url}`
    })
    .join('\n')
}
