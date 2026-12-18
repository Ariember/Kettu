import { useRef, useState, type ReactNode } from 'react'
import { Globe02Icon } from '@hugeicons/core-free-icons'
import { HugeiconsIcon } from '@hugeicons/react'
import { useTranslation } from 'react-i18next'
import type { IconGapProps } from '@shared/markdown-icon-link-gap'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogTitle,
} from '@renderer/components/ui/alert-dialog'
import { Badge } from '@renderer/components/ui/badge'
import { Checkbox } from '@renderer/components/ui/checkbox'
import { addressParts, readableRest } from '@renderer/lib/web-address'
import { CopyButton } from '@renderer/features/git/copy-button'
import { hasUserinfo, linkHost, linkSite } from './link-open'
import { WebLink, type LinkConfirmProps } from './markdown/web-link'
import { closeLinkConfirm, confirmLinkOpen, useLinkConfirmStore } from './open-link'

function SiteIcon() {
  return (
    <span className="flex size-8 shrink-0 items-center justify-center rounded-xl bg-card text-secondary shadow-outline">
      <HugeiconsIcon icon={Globe02Icon} strokeWidth={1.9} aria-hidden className="size-4" />
    </span>
  )
}

/** Show the parsed host and focus Cancel when user information could obscure the destination. */
export function LinkConfirm({ url, open, onClose, onOpen }: LinkConfirmProps) {
  const { t } = useTranslation(['session', 'common'])
  const cancel = useRef<HTMLButtonElement>(null)
  const confirm = useRef<HTMLButtonElement>(null)
  const [remember, setRemember] = useState(false)
  const host = linkHost(url)
  const parts = addressParts(url)
  if (!host || !parts) return null
  const userinfo = hasUserinfo(url)
  const site = userinfo ? null : linkSite(url)
  const browserName = t('link.yourBrowser')
  const always =
    site === null
      ? null
      : host.prefix === ''
        ? t('link.alwaysHost', { browser: browserName })
        : t('link.alwaysSite', { site, browser: browserName })
  return (
    <AlertDialog surface="permission" open={open} onOpenChange={(next) => !next && onClose()}>
      <AlertDialogContent
        initialFocus={userinfo ? cancel : confirm}
        className="gap-0 p-0 data-[size=default]:sm:max-w-105"
      >
        <AlertDialogTitle className="px-5.5 pt-5">{t('link.title')}</AlertDialogTitle>
        {/* Without min-w-0 a long path's nowrap width would widen the dialog's grid column. */}
        <div className="min-w-0 px-5.5 pt-3.5">
          <div className="flex items-start gap-3 rounded-xl bg-subtle py-3 pr-2.5 pl-3">
            <SiteIcon />
            <div dir="ltr" className="min-w-0 flex-1" data-selectable="">
              <div className="text-row leading-[1.4] font-semibold text-primary">
                {host.prefix && (
                  <span className="font-normal break-all text-secondary">{host.prefix}</span>
                )}
                <span className="whitespace-nowrap">{host.domain}</span>
                {host.port && <span className="font-normal text-secondary">{host.port}</span>}
                <Badge
                  variant="warning"
                  className="relative -top-px ml-2 h-4.5 px-1.5 font-semibold"
                >
                  {t('link.firstVisit')}
                </Badge>
              </div>
              <div className="mt-0.5 truncate font-mono text-code leading-4 text-tertiary">
                {readableRest(parts.rest)}
              </div>
            </div>
            <CopyButton text={url} label={t('link.copy')} size="icon-sm" />
          </div>
          <AlertDialogDescription
            className={
              userinfo
                ? 'mt-2.5 text-hint text-danger'
                : 'mt-2.5 text-hint leading-normal text-tertiary'
            }
          >
            {userinfo ? t('link.userinfo') : t('link.firstVisitNote')}
          </AlertDialogDescription>
          {always && (
            <label className="mt-3.5 flex items-center gap-2.25 text-control text-primary">
              <Checkbox checked={remember} onCheckedChange={setRemember} />
              {always}
            </label>
          )}
        </div>
        <AlertDialogFooter className="px-5.5 pt-4.5 pb-4.5">
          <AlertDialogCancel ref={cancel}>{t('common:actions.cancel')}</AlertDialogCancel>
          <AlertDialogAction
            ref={confirm}
            onClick={() => {
              onOpen(remember && always !== null)
              onClose()
            }}
          >
            {t('link.openIn', { browser: browserName })}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

/**
 * Global "Open link?" dialog host, mounted once in App so links triggered from popovers, menus,
 * sidebars, git views, and terminals can ask even after their trigger unmounts.
 */
export function LinkConfirmHost() {
  const request = useLinkConfirmStore((s) => s.request)
  if (!request) return null
  return (
    <LinkConfirm
      key={request.key}
      url={request.url}
      open={request.open}
      onClose={closeLinkConfirm}
      onOpen={confirmLinkOpen}
    />
  )
}

/**
 * A web link that opens as a reply's does, through the "Open link?" dialog when it asks: a link
 * in a reply, a remote image's, or a web address in a notice's text.
 */
export function ConfirmedLink({
  url,
  preserveText,
  children,
  'data-icon-gap-start': iconGapStart,
  'data-icon-gap-end': iconGapEnd,
}: {
  url: string
  preserveText?: boolean
  children?: ReactNode
} & IconGapProps) {
  return (
    <WebLink
      url={url}
      preserveText={preserveText}
      confirm={LinkConfirm}
      data-icon-gap-start={iconGapStart}
      data-icon-gap-end={iconGapEnd}
    >
      {children}
    </WebLink>
  )
}
