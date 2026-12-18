import {
  isValidElement,
  useContext,
  useMemo,
  useRef,
  useState,
  type ComponentType,
  type KeyboardEvent,
  type ReactNode,
} from 'react'
import {
  Copy01Icon,
  Globe02Icon,
  Link01Icon,
  LinkSquare02Icon,
  Tag01Icon,
} from '@hugeicons/core-free-icons'
import { HugeiconsIcon } from '@hugeicons/react'
import { useTranslation } from 'react-i18next'
import { githubReferenceFromLink, type GitHubReference } from '@shared/git'
import type { IconGapProps } from '@shared/markdown-icon-link-gap'
import type { PluginLinkCard } from '@shared/plugin-refs'
import { DEFAULT_SETTINGS } from '@shared/settings'
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuShortcut,
  ContextMenuTrigger,
} from '@renderer/components/ui/context-menu'
import { HoverCard, HoverCardContent, HoverCardTrigger } from '@renderer/components/ui/hover-card'
import { Tooltip, TooltipContent, TooltipTrigger } from '@renderer/components/ui/tooltip'
import {
  REFERENCE_CARD_CLASS,
  ReferenceCard,
  ReferenceText,
} from '@renderer/features/git/gh-reference'
import { useNoHover } from '@renderer/hooks/use-no-hover'
import { formatShortcut, isMod } from '@renderer/lib/platform'
import { cn } from '@renderer/lib/utils'
import { useSettingsStore } from '@renderer/stores/settings'
import { bareParts, isBareLink, isLocalLink, linkHost, markdownLink } from '../link-open'
import { openBrowserLink, openSessionLink, rememberDestination } from '../open-link'
import { InsideLink } from './live'
import { LinkCardView, PluginReferenceCard, PluginReferenceText } from './plugin-link'
import {
  clipLinkTitle,
  usePluginLink,
  useWebPreview,
  type PluginLink,
  type PluginLinkFailure,
} from './use-plugin-link'

/** What the "Open link?" dialog is given; `link-confirm.tsx` draws it. */
export interface LinkConfirmProps {
  url: string
  open: boolean
  onClose: () => void
  onOpen: (remember: boolean) => void
}

/** Mark local links with a tinted globe. */
function SiteTile({ url, inline = true }: { url: string; inline?: boolean }) {
  const tile = cn(
    'inline-flex size-4 shrink-0 items-center justify-center overflow-hidden rounded-(--link-icon-radius) leading-none',
    inline && 'relative -top-[1.5px] mr-1.5 align-middle',
  )
  if (isLocalLink(url)) {
    return (
      <span
        aria-hidden
        data-kettu-slot="link-icon"
        data-local=""
        className={cn(
          tile,
          'bg-[color-mix(in_srgb,var(--thread-fox)_14%,transparent)] text-(--thread-fox)',
        )}
      >
        <HugeiconsIcon icon={Globe02Icon} strokeWidth={1.9} aria-hidden className="size-2.5" />
      </span>
    )
  }
  return (
    <span
      aria-hidden
      data-kettu-slot="link-icon"
      className={cn(tile, 'bg-(--link-icon-bg) text-tertiary')}
    >
      <HugeiconsIcon icon={Globe02Icon} strokeWidth={1.9} aria-hidden className="size-3.5" />
    </span>
  )
}

/** Bare public web link with its fetched page title; Markdown-wrapped links keep their own text. */
function WebPreviewText({ url, card }: { url: string; card: PluginLinkCard }) {
  const host = card.label ?? bareParts(url)?.host ?? ''
  return (
    <>
      <span className="whitespace-nowrap">
        <SiteTile url={url} />
        {host ? <span className="font-medium">{host}</span> : null}
      </span>
      <span className={host ? 'text-tertiary' : 'font-medium'}>
        {host ? ' · ' : ''}
        {clipLinkTitle(card.title)}
      </span>
    </>
  )
}

/** Automatic metadata preview card for an ordinary public web link. */
function WebPreviewCard({ card, url }: { card: PluginLinkCard; url: string }) {
  return (
    <LinkCardView
      card={card}
      url={url}
      headerMark={<SiteTile url={url} inline={false} />}
      defaultIcon="globe"
    />
  )
}

function textOf(node: ReactNode): string {
  if (typeof node === 'string' || typeof node === 'number') return String(node)
  if (Array.isArray(node)) return node.map(textOf).join('')
  if (isValidElement<{ children?: ReactNode }>(node)) return textOf(node.props.children)
  return ''
}

const graphemes = new Intl.Segmenter(undefined, { granularity: 'grapheme' })
// Holds formatted link text to the tile, where it cannot be split at its first character.
const WORD_JOINER = String.fromCodePoint(0x2060)

/** The first character as the reader sees it, and the rest. */
function splitFirst(text: string): [string, string] {
  const first = graphemes.segment(text)[Symbol.iterator]().next().value?.segment ?? ''
  return [first, text.slice(first.length)]
}

/**
 * The tile and the text, which keeps its first character on the tile's line, so a long link
 * wraps without leaving the tile and its piece of line behind. A bare address shows its host in
 * medium weight and the rest of it in the tertiary gray, without its scheme, unless `preserveText`
 * keeps the original written address verbatim.
 */
function LinkText({
  url,
  preserveText = false,
  children,
}: {
  url: string
  preserveText?: boolean
  children: ReactNode
}) {
  const tile = <SiteTile url={url} />
  const text = textOf(children)
  const bare = !preserveText && isBareLink(text, url) ? bareParts(url) : null
  if (bare) {
    const [first, host] = splitFirst(bare.host)
    return (
      <>
        <span className="whitespace-nowrap">
          {tile}
          <span className="font-medium">{first}</span>
        </span>
        <span className="font-medium">{host}</span>
        {bare.rest && <span className="text-tertiary">{bare.rest}</span>}
      </>
    )
  }
  const plain =
    typeof children === 'string' ||
    (Array.isArray(children) && children.every((child) => typeof child === 'string'))
  if (plain) {
    const [first, rest] = splitFirst(text)
    return (
      <>
        <span className="whitespace-nowrap">
          {tile}
          {first}
        </span>
        {rest}
      </>
    )
  }
  return (
    <>
      {tile}
      {WORD_JOINER}
      {children}
    </>
  )
}

/** An ordinary link's site and whole address, and why a plugin that knows it could not read it. */
function AddressPreview({ url, failure }: { url: string; failure: PluginLinkFailure | null }) {
  const { t } = useTranslation('session')
  const host = linkHost(url)
  return (
    <div inert dir="ltr" className="flex max-w-[340px] flex-col gap-1 px-2 pt-1.5 pb-1">
      {host && (
        <div className="text-menu font-medium text-primary [overflow-wrap:anywhere]">
          <SiteTile url={url} />
          {host.prefix && <span className="font-normal text-secondary">{host.prefix}</span>}
          {host.domain}
          {host.port && <span className="font-normal text-secondary">{host.port}</span>}
        </div>
      )}
      <div className="text-small text-tertiary [overflow-wrap:anywhere]">{url}</div>
      {failure && (
        <div className="line-clamp-3 text-xs text-tertiary">
          {t('link.pluginFailed', { plugin: failure.plugin, message: failure.message })}
        </div>
      )}
    </div>
  )
}

/**
 * Where nothing can hover, as on a phone, a link's menu leads with what hovering it shows
 * elsewhere. Only to read: it is inert, so the menu's focus and keys stay on its items.
 */
function MenuPreview({
  url,
  reference,
  pluginLink,
  pluginFailure,
  webPreview,
}: {
  url: string
  reference: GitHubReference | null
  pluginLink: PluginLink | null
  pluginFailure: PluginLinkFailure | null
  webPreview: PluginLinkCard | null
}) {
  const noHover = useNoHover()
  if (!noHover) return null
  const card = reference ? (
    <ReferenceCard reference={reference} />
  ) : pluginLink ? (
    <PluginReferenceCard link={pluginLink} url={url} />
  ) : webPreview ? (
    <WebPreviewCard card={webPreview} url={url} />
  ) : null
  return (
    <>
      {card ? (
        <div inert className={cn(REFERENCE_CARD_CLASS, 'max-w-full px-2 pt-2 pb-1.75')}>
          {card}
        </div>
      ) : (
        <AddressPreview url={url} failure={pluginFailure} />
      )}
      <ContextMenuSeparator />
    </>
  )
}

interface WebLinkProps extends IconGapProps {
  url: string
  children?: ReactNode
  /** Keep the original written text instead of hiding the scheme or swapping in a page title. */
  preserveText?: boolean
  confirm: ComponentType<LinkConfirmProps>
}

/** Draw nested links as text so a click opens only the outer link. */
export function WebLink(props: WebLinkProps) {
  if (useContext(InsideLink)) return props.children ?? props.url
  return <OuterWebLink {...props} />
}

function OuterWebLink({
  url,
  children,
  preserveText = false,
  confirm: Confirm,
  'data-icon-gap-start': iconGapStart,
  'data-icon-gap-end': iconGapEnd,
}: WebLinkProps) {
  const { t } = useTranslation('session')
  const thread = useSettingsStore((s) => s.settings.thread)
  const [menuOpen, setMenuOpen] = useState(false)
  // The dialog's run: a new key each time, so its choices start afresh.
  const [ask, setAsk] = useState<{ key: number; open: boolean }>()
  const link = useRef<HTMLAnchorElement>(null)
  // A link that wraps has a box per line; the tooltip starts at the first, where the link does.
  const firstLine = useMemo(
    () => ({
      getBoundingClientRect: () =>
        link.current?.getClientRects()[0] ?? link.current?.getBoundingClientRect() ?? new DOMRect(),
      get contextElement() {
        return link.current ?? undefined
      },
    }),
    [],
  )

  const label = children ?? url
  const bare = isBareLink(textOf(label), url)
  const formatBare = bare && !preserveText
  const reference = useMemo<GitHubReference | null>(() => githubReferenceFromLink(url), [url])
  // A link a plugin knows, which is plain until the plugin's card for it has come.
  const {
    link: pluginLink,
    failure: pluginFailure,
    matched: pluginMatched,
  } = usePluginLink(url, link)
  const webLinkPreviews = thread.webLinkPreviews ?? DEFAULT_SETTINGS.thread.webLinkPreviews
  // Ordinary public web links auto-render metadata cards; failures keep the plain link & tooltip.
  const webPreview = useWebPreview(
    url,
    link,
    webLinkPreviews && !reference && !pluginMatched && !isLocalLink(url),
  )
  const browserName = t('link.yourBrowser')
  const openFromClick = () => {
    openSessionLink(url, () => setAsk((last) => ({ key: (last?.key ?? 0) + 1, open: true })))
  }
  const copy = (text: string) => void navigator.clipboard.writeText(text)

  const onMenuKey = (event: KeyboardEvent) => {
    if (event.key !== 'Enter' || !isMod(event) || event.nativeEvent.isComposing) return
    event.preventDefault()
    event.stopPropagation()
    setMenuOpen(false)
    openFromClick()
  }

  const anchor = (
    <ContextMenuTrigger
      className="select-text"
      render={
        <a
          ref={link}
          href={url}
          rel="noreferrer"
          draggable={false}
          data-streamdown="link"
          data-kettu-slot="link"
          data-icon-gap-start={iconGapStart}
          data-icon-gap-end={iconGapEnd}
          onClick={(event) => {
            event.preventDefault()
            openFromClick()
          }}
          onAuxClick={(event) => {
            if (event.button !== 1) return
            event.preventDefault()
            openFromClick()
          }}
          className={cn(
            'thread-link rounded-xs outline-none focus-ring',
            (bare || preserveText) && '[overflow-wrap:anywhere]',
          )}
        />
      }
    />
  )
  const text = (
    <InsideLink value>
      {reference ? (
        <ReferenceText reference={reference} bare={formatBare}>
          {label}
        </ReferenceText>
      ) : pluginLink ? (
        <PluginReferenceText link={pluginLink} bare={formatBare}>
          {label}
        </PluginReferenceText>
      ) : webPreview && formatBare ? (
        <WebPreviewText url={url} card={webPreview} />
      ) : (
        <LinkText url={url} preserveText={preserveText}>
          {label}
        </LinkText>
      )}
    </InsideLink>
  )

  return (
    <>
      <ContextMenu open={menuOpen} onOpenChange={setMenuOpen}>
        {reference || pluginLink || webPreview ? (
          <HoverCard>
            <HoverCardTrigger delay={400} render={anchor}>
              {text}
            </HoverCardTrigger>
            <HoverCardContent
              anchor={firstLine}
              align="start"
              sideOffset={6}
              className={REFERENCE_CARD_CLASS}
            >
              {reference ? (
                <ReferenceCard reference={reference} />
              ) : pluginLink ? (
                <PluginReferenceCard link={pluginLink} url={url} />
              ) : (
                <WebPreviewCard card={webPreview!} url={url} />
              )}
            </HoverCardContent>
          </HoverCard>
        ) : (
          <Tooltip>
            <TooltipTrigger delay={500} render={anchor}>
              {text}
            </TooltipTrigger>
            <TooltipContent anchor={firstLine} align="start" sideOffset={6} className="max-w-md">
              <HugeiconsIcon
                icon={LinkSquare02Icon}
                strokeWidth={1.9}
                aria-hidden
                className="size-2.75"
              />
              <span className="min-w-0 [overflow-wrap:anywhere]">
                {t('link.opensIn', { url, browser: browserName })}
                {pluginFailure && (
                  <span className="mt-0.5 line-clamp-3 opacity-70">
                    {t('link.pluginFailed', {
                      plugin: pluginFailure.plugin,
                      message: pluginFailure.message,
                    })}
                  </span>
                )}
              </span>
            </TooltipContent>
          </Tooltip>
        )}
        <ContextMenuContent
          className="min-w-60 max-w-[calc(100vw-16px)]"
          onKeyDownCapture={onMenuKey}
        >
          <MenuPreview
            url={url}
            reference={reference}
            pluginLink={pluginLink}
            pluginFailure={pluginFailure}
            webPreview={webPreview}
          />
          <ContextMenuItem onClick={openFromClick}>
            <HugeiconsIcon
              icon={LinkSquare02Icon}
              strokeWidth={1.9}
              aria-hidden
              className="size-3.75"
            />
            {t('link.openIn', { browser: browserName })}
            <ContextMenuShortcut>{formatShortcut('Enter')}</ContextMenuShortcut>
          </ContextMenuItem>
          <ContextMenuSeparator />
          <ContextMenuItem onClick={() => copy(url)}>
            <HugeiconsIcon icon={Copy01Icon} strokeWidth={1.9} aria-hidden />
            {t('link.copy')}
          </ContextMenuItem>
          <ContextMenuItem onClick={() => copy(markdownLink(textOf(label), url))}>
            <HugeiconsIcon icon={Link01Icon} strokeWidth={1.9} aria-hidden />
            {t('link.copyMarkdown')}
          </ContextMenuItem>
          {reference && reference.kind !== 'stack' && (
            <ContextMenuItem
              onClick={() => copy(`${reference.owner}/${reference.repo}#${reference.number}`)}
            >
              <HugeiconsIcon icon={Tag01Icon} strokeWidth={1.9} aria-hidden />
              {t('link.copyReference')}
            </ContextMenuItem>
          )}
        </ContextMenuContent>
      </ContextMenu>
      {ask && (
        <Confirm
          key={ask.key}
          url={url}
          open={ask.open}
          onClose={() => setAsk((last) => last && { ...last, open: false })}
          onOpen={(remember) => {
            if (remember) rememberDestination(url)
            openBrowserLink(url)
          }}
        />
      )}
    </>
  )
}
