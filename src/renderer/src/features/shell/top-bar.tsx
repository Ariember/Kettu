import {
  lazy,
  Suspense,
  useLayoutEffect,
  useRef,
  useState,
  type ComponentProps,
  type CSSProperties,
  type ReactNode,
} from 'react'
import { SidebarLeftIcon } from '@hugeicons/core-free-icons'
import { useTranslation } from 'react-i18next'
import { useHistoryDialog } from '@renderer/app/history'
import { Icon } from '@renderer/components/affect/app-shell'
import { BackForward } from '@renderer/features/shell/back-forward'
import { DebugMarker } from '@renderer/features/shell/debug-mode'
import { TITLE_BUTTON } from '@renderer/features/shell/title-button'
import { ToolbarButtonShell, ToolbarItemButton } from '@renderer/features/shell/toolbar-buttons'
import { useToolbarStore, visibleToolbarItems } from '@renderer/features/shell/toolbar-model'
import { useNotices } from '@renderer/features/sidebar/notices'
import { useFormattedShortcut } from '@renderer/lib/shortcuts'
import { cn } from '@renderer/lib/utils'
import { useSettingsStore } from '@renderer/stores/settings'
import { toggleSidebar, useViewStore } from '@renderer/stores/view'
import { useCornered } from './corner'
import { useNarrowWindow } from './narrow'
import { leaveToggle, pointAtToggle } from './sidebar-peek'

const HistoryDialog = lazy(() =>
  import('@renderer/features/shell/history-dialog').then((m) => ({ default: m.HistoryDialog })),
)

/** Reserve space for navigation controls when the sidebar is hidden. */
export function TopBar({
  children,
  className,
  cornered: given,
}: {
  children: ReactNode
  className?: string
  /** Whether it may take the window's top left corner; with the sidebar shown, none does. */
  cornered?: boolean
}) {
  const corner = useCornered()
  const cornered = (given ?? true) && corner
  return (
    <header
      data-kettu-region="topbar"
      className={cn(
        '@container/top-bar flex h-top-bar shrink-0 items-center gap-2.5 bg-app pr-3 pl-5 [--agent-dot-ring:var(--bg-app)]',
        className,
        cornered && 'pl-(--corner-inset)',
      )}
    >
      {cornered && <CornerControlsSpace />}
      {children}
    </header>
  )
}

/** Keeps the sidebar toggle, navigation and left toolbar in the same place as the sidebar moves. */
export function CornerControls() {
  const toolbarLeft = useSettingsStore((s) => s.settings.appearance.toolbarLeft)
  const toolbarRight = useSettingsStore((s) => s.settings.appearance.toolbarRight)
  const toolbarHidden = useSettingsStore((s) => s.settings.appearance.toolbarHidden)
  const folded = useToolbarStore((s) => s.folded)
  const historyOpen = useHistoryDialog((s) => s.open)
  const [historyMounted, setHistoryMounted] = useState(historyOpen)
  if (historyOpen && !historyMounted) setHistoryMounted(true)

  const { left, showHistory } = visibleToolbarItems({ toolbarLeft, toolbarRight, toolbarHidden })
  const foldedSet = new Set(folded)
  const visibleLeft = left.filter((item) => !foldedSet.has(item))

  return (
    <>
      <SidebarToggle />
      {showHistory && <BackForward />}
      {visibleLeft.map((item) => (
        <ToolbarItemButton key={item} item={item} side="left" />
      ))}
      <DebugMarker />
      {historyMounted && (
        <Suspense fallback={null}>
          <HistoryDialog />
        </Suspense>
      )}
    </>
  )
}

/** Reserves the corner controls' width in a head without moving the controls into that sheet. */
export function CornerControlsSpace({ className }: { className?: string; divided?: boolean }) {
  const measured = useToolbarStore((s) => s.cornerControlsWidth)
  return (
    <div aria-hidden data-corner-space="" className={cn('flex shrink-0 items-center', className)}>
      <span
        className="h-7 w-(--corner-controls) shrink-0"
        style={
          measured != null ? ({ '--corner-controls': `${measured}px` } as CSSProperties) : undefined
        }
      />
    </div>
  )
}

export function TopBarGroup({ children, className, ref, ...props }: ComponentProps<'div'>) {
  return (
    <div ref={ref} {...props} className={cn('flex items-center', className)}>
      {children}
    </div>
  )
}

export function SidebarToggle({ className }: { className?: string }) {
  const { t } = useTranslation('shell')
  const collapsed = useViewStore((s) => s.sidebarCollapsed)
  const drawer = useViewStore((s) => s.sidebarDrawer)
  // A narrow window's sidebar is a drawer, shown only while it is open.
  const shown = useNarrowWindow() ? drawer : !collapsed
  const { summary } = useNotices()
  // The sidebar shows over the page while the pointer is on this button, which says the same.
  const peeking = useViewStore((s) => s.sidebarPeek !== null)
  const button = useRef<HTMLButtonElement>(null)
  // Move focus out of the sidebar before collapsing makes it inert; a closing drawer, whose own
  // button App Shell would return it to is not drawn, gives it back to this one.
  useLayoutEffect(
    () =>
      useViewStore.subscribe((state, previous) => {
        const at = document.activeElement
        if (state.sidebarCollapsed && !previous.sidebarCollapsed) {
          if (at?.closest('.ui-as-side')) button.current?.focus()
        } else if (!state.sidebarDrawer && previous.sidebarDrawer) {
          if (!at || at === document.body || at.closest('.ui-as-side')) button.current?.focus()
        }
      }),
    [],
  )
  // Hidden, the sidebar's notices are out of sight, so the toggle marks and names them.
  const notices = shown ? null : summary
  const label = shown ? t('topBar.hideSidebar') : t('topBar.showSidebar')
  const sidebarShortcut = useFormattedShortcut('toggleSidebar')
  return (
    <ToolbarButtonShell
      tooltipDisabled={peeking}
      tooltipClassName={cn(notices && 'flex-col items-start gap-0.5')}
      tooltip={
        <>
          <span>
            {label} <span className="opacity-60">{sidebarShortcut}</span>
          </span>
          {notices?.labels.map((notice) => (
            <span key={notice} className="opacity-60">
              {notice}
            </span>
          ))}
        </>
      }
      button={
        <button
          ref={button}
          type="button"
          data-sidebar-toggle=""
          aria-label={label}
          aria-expanded={shown}
          aria-description={notices?.name}
          onClick={toggleSidebar}
          onPointerEnter={(event) => event.pointerType !== 'touch' && pointAtToggle()}
          onPointerLeave={leaveToggle}
          className={cn(TITLE_BUTTON, className)}
        />
      }
    >
      <Icon icon={SidebarLeftIcon} size={16} />
      {notices && (
        <span
          aria-hidden
          className="absolute top-1.25 right-1.25 size-1.5 rounded-full bg-attention-dot shadow-[0_0_0_1.5px_var(--bg-sidebar)]"
        />
      )}
    </ToolbarButtonShell>
  )
}
