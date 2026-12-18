import { useEffect } from 'react'
import { canTriggerMarkdownPreviewFind } from '@shared/markdown-find'
import { canTriggerPromptStashShortcut, isPromptStashShortcutEvent } from '@shared/prompt-stash'
import {
  CUSTOMIZABLE_SHORTCUT_IDS,
  isCustomizedShortcut,
  matchesShortcutEvent,
  parseShortcut,
  resolveShortcut,
  shouldAllowShortcutInFocus,
  type CustomizableShortcutId,
  type CustomShortcutOverrides,
  type ParsedShortcut,
  type ShortcutFocusContext,
} from '@shared/shortcuts'
import { recordAction } from '@renderer/lib/action-log'
import { deepActiveElement, eventOriginTarget } from '@renderer/lib/affect-popover'
import { isMac, isMod, platform } from '@renderer/lib/platform'
import { queryProtectedOverlayLayers } from '@renderer/lib/protected-surface'
import { isShortcutRecordingActive } from '@renderer/lib/shortcuts'
import { closeBotSwarm, openBotSwarm, useBotPanelStore } from '@renderer/stores/bot-panel'
import { useProjectsStore } from '@renderer/stores/projects'
import { shownProjectBotIdsKey, parseShownProjectBotIds, useBotsStore } from '@renderer/stores/bots'
import { awayHosts, sidebarHosts } from '@renderer/stores/hosts'
import { useSessionsStore, visibleOrder } from '@renderer/stores/sessions'
import { toggleSideChatFocus } from '@renderer/stores/side-chat'
import { useThreadsStore } from '@renderer/stores/threads'
import { useTasksStore } from '@renderer/stores/tasks'
import { useSettingsStore } from '@renderer/stores/settings'
import { resolveSwarmCoordinatorSessionId } from '@renderer/features/swarm/swarm-model'
import { markSwarmAutoOpenDismissed } from '@renderer/features/swarm/swarm-store'
import {
  focusPaneAt,
  openSession,
  openSettings,
  openTask,
  hasPanelProject,
  panelOf,
  panelSession,
  sessionsShown,
  shownPanel,
  taskPanel,
  toggleSearch,
  toggleShortcuts,
  toggleSidebar,
  toggleSidePane,
  toggleTerminal,
  useViewStore,
} from '@renderer/stores/view'
import { focusedPane, paneOrder } from '@renderer/features/split/layout'
import { newSession, newSessionNoProject } from './actions'
import { closeCurrent } from './close'
import { emitAppEvent } from './events'
import { back, forward, historyKey, navigateHistory, toggleHistory } from './history'
import { usedPane } from './used-pane'

/** Whether a key event is the new-session-without-project shortcut (Mod already checked, no Alt). */
export function isNewSessionNoProjectKey(
  event: Pick<KeyboardEvent, 'key' | 'code' | 'shiftKey'>,
): boolean {
  return event.shiftKey && (event.code === 'KeyN' || event.key.toLowerCase() === 'n')
}

const NON_TEXT_INPUT_TYPES = new Set([
  'button',
  'submit',
  'reset',
  'checkbox',
  'radio',
  'file',
  'image',
  'range',
  'color',
  'hidden',
])

/** 判断节点是否属于表单文本输入控件（input/textarea/select/contenteditable）。 */
function isTextFormControl(target: EventTarget | null): boolean {
  if (!target || typeof target !== 'object') return false
  const el = target as Partial<HTMLElement>
  const tag = el.tagName?.toUpperCase()
  if (tag === 'TEXTAREA' || tag === 'SELECT') return true
  if (tag === 'INPUT') {
    const input = target as HTMLInputElement
    if (input.disabled || input.readOnly) return false
    return !NON_TEXT_INPUT_TYPES.has((input.type || 'text').toLowerCase())
  }
  return Boolean(el.isContentEditable)
}

/** 采集当前按键发生时的焦点区域上下文，供共享焦点隔离策略判定。 */
function collectFocusContext(
  target: EventTarget | null,
  activeElement: Element | null,
): { focus: ShortcutFocusContext; terminalHost: Element | null } {
  const terminalHost =
    closestElement(activeElement, '[data-terminal]') ?? closestElement(target, '[data-terminal]')
  const inTerminal =
    terminalHost !== null ||
    closestMatch(activeElement, '[data-bottom-terminal]') ||
    closestMatch(target, '[data-bottom-terminal]')
  const inCodeEditor =
    closestMatch(target, '[data-code-editor]') || closestMatch(activeElement, '[data-code-editor]')
  const inComposer =
    !inCodeEditor &&
    (closestMatch(target, '.cm-content, .cm-editor') ||
      closestMatch(activeElement, '.cm-content, .cm-editor'))
  const inTextInput =
    !inCodeEditor && !inComposer && (isTextFormControl(target) || isTextFormControl(activeElement))

  return {
    terminalHost,
    focus: {
      recording: isShortcutRecordingActive(),
      inTerminal,
      inCodeEditor,
      inTextInput,
      inComposer,
    },
  }
}

/** 判断按键事件是否为提示词暂存快捷键（Alt+Shift+S），避开 Swarm 的 Alt+S 与保存键 Mod+S。 */
export function isPromptStashKey(
  event: Pick<
    KeyboardEvent,
    'key' | 'code' | 'altKey' | 'shiftKey' | 'ctrlKey' | 'metaKey' | 'isComposing' | 'repeat'
  > & { keyCode?: number },
): boolean {
  return isPromptStashShortcutEvent(event, platform)
}

export { canTriggerPromptStashShortcut }

interface CompiledShortcut {
  binding: string
  parsed: ParsedShortcut
  wantMeta: boolean
  wantCtrl: boolean
  customized: boolean
}

type CompiledShortcutTable = Record<CustomizableShortcutId, CompiledShortcut | null>

const compiledOverrides = new WeakMap<CustomShortcutOverrides, CompiledShortcutTable>()
let defaultShortcuts: CompiledShortcutTable | undefined

function buildCompiledShortcuts(overrides?: CustomShortcutOverrides): CompiledShortcutTable {
  const mac = platform === 'darwin'
  const table = {} as CompiledShortcutTable
  for (const id of CUSTOMIZABLE_SHORTCUT_IDS) {
    const binding = resolveShortcut(id, overrides)
    const parsed = parseShortcut(binding)
    table[id] = parsed
      ? {
          binding,
          parsed,
          wantMeta: mac ? parsed.mod : false,
          wantCtrl: mac ? parsed.ctrl : parsed.mod || parsed.ctrl,
          customized: isCustomizedShortcut(id, overrides, platform),
        }
      : null
  }
  return table
}

function compiledShortcutsFor(
  overrides: CustomShortcutOverrides | null | undefined,
): CompiledShortcutTable {
  if (!overrides) return (defaultShortcuts ??= buildCompiledShortcuts())
  let cached = compiledOverrides.get(overrides)
  if (!cached) {
    cached = buildCompiledShortcuts(overrides)
    compiledOverrides.set(overrides, cached)
  }
  return cached
}

/** Respect IME composition, shortcut recording and the focused control's own keys. */
export function useKeyboardShortcuts(): void {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return
      if (event.isComposing || event.keyCode === 229) {
        // The input method has had the key by now, so preventing it leaves the composition be.
        if (keepHistoryKey(event, platform)) event.preventDefault()
        return
      }
      const { focus, terminalHost } = collectFocusContext(
        eventOriginTarget(event),
        deepActiveElement(),
      )
      // 快捷键录制态期间绝不触发任何应用快捷键。
      if (focus.recording) return

      // Emergency safe-mode theme shortcut: Mod+Alt+Shift+T switches to the built-in theme.
      if (
        !event.repeat &&
        isMod(event) &&
        event.altKey &&
        event.shiftKey &&
        (event.code === 'KeyT' || event.key.toLowerCase() === 't')
      ) {
        event.preventDefault()
        void window.kettu?.themes?.enterSafeMode?.()
        return
      }

      const view = useViewStore.getState()
      const overrides = useSettingsStore.getState().settings.shortcuts?.overrides
      const compiled = compiledShortcutsFor(overrides)
      const inTerminal = focus.inTerminal

      const matchCustom = (id: CustomizableShortcutId): boolean => {
        const entry = compiled[id]
        if (!entry) return false
        if (
          event.metaKey !== entry.wantMeta ||
          event.ctrlKey !== entry.wantCtrl ||
          event.altKey !== entry.parsed.alt ||
          event.shiftKey !== entry.parsed.shift
        ) {
          return false
        }
        if (!matchesShortcutEvent(event, entry.binding, platform)) return false
        return shouldAllowShortcutInFocus(id, entry.binding, focus, platform, entry.customized)
      }

      const resolveTerminalPanel = (): string | null => {
        // When focus is inside a side panel (including a retained split panel), toggle that
        // panel's terminal; otherwise toggle the focused split pane's own terminal.
        const sidePanelKey =
          closestElement(document.activeElement, '[data-side-panel]')?.getAttribute(
            'data-side-panel',
          ) || null
        if (sessionsShown(view.main)) {
          const panel =
            sidePanelKey ??
            panelOf(
              focusedPane(view.layout).view,
              view.projectPath,
              useProjectsStore.getState().projects,
            )
          return hasPanelProject(panel) ? panel : null
        }
        return view.main.kind === 'bot' ? shownPanel(view) : null
      }

      // Toggle the terminal (Ctrl+` by default).
      if (matchCustom('toggleTerminal')) {
        // A session's More menu opens its own session's terminal on Ctrl+`.
        if (
          event.ctrlKey &&
          !event.metaKey &&
          !event.altKey &&
          !event.shiftKey &&
          event.code === 'Backquote' &&
          document.querySelector(MENU_OPENS_TERMINAL)
        ) {
          return
        }
        event.preventDefault()
        const panel = resolveTerminalPanel()
        if (!panel || view.settings.open) return
        toggleTerminal(panel)
        return
      }

      // Create a terminal (Ctrl+Shift+`).
      if (
        event.ctrlKey &&
        event.shiftKey &&
        !event.metaKey &&
        !event.altKey &&
        event.code === 'Backquote'
      ) {
        event.preventDefault()
        const panel = resolveTerminalPanel()
        if (!panel || view.settings.open) return
        emitAppEvent({ kind: 'new-terminal', panel })
        return
      }

      // Navigate back or forward in history.
      const step = historyStep(event, platform)
      if (step) {
        if (popupOpen()) return
        return run(event, step === 'back' ? back : forward)
      }

      // Toggle the Swarm panel (Alt+S by default).
      if (
        matchCustom('toggleSwarm') &&
        !view.settings.open &&
        !layerOpen() &&
        (sessionsShown(view.main) || view.main.kind === 'bot')
      ) {
        let currentSessionId: string | null = null
        let activeBotId: string | null = null
        if (sessionsShown(view.main)) {
          const focused = focusedPane(view.layout).view
          currentSessionId = focused.kind === 'session' ? focused.sessionId : null
        } else if (view.main.kind === 'bot') {
          const botId = view.main.botId
          const botPanelState = useBotPanelStore.getState()
          const inBotChat =
            view.botManage?.botId !== botId &&
            botPanelState.memoryDoc?.botId !== botId &&
            botPanelState.record !== botId
          if (inBotChat) {
            const panel = shownPanel(view)
            currentSessionId = panel ? panelSession(panel) : null
            activeBotId = botId
          }
        }
        if (currentSessionId) {
          const coordinatorId = resolveSwarmCoordinatorSessionId(
            currentSessionId,
            useSessionsStore.getState().byId,
            useThreadsStore.getState().replicas,
          )
          if (coordinatorId) {
            const targetSessionId = currentSessionId
            const targetBotId = activeBotId
            return run(event, () => {
              if (targetBotId !== null) {
                if (view.sidePane[targetSessionId] === 'swarm') {
                  closeBotSwarm(targetSessionId, { markDismissed: true })
                } else {
                  openBotSwarm(targetSessionId, targetBotId)
                }
                return
              }
              if (view.sidePane[targetSessionId] === 'swarm') {
                markSwarmAutoOpenDismissed(targetSessionId)
              }
              toggleSidePane(targetSessionId, 'swarm')
            })
          }
        }
      }

      // Start a session without a project.
      if (matchCustom('newSessionNoProject')) {
        if (event.repeat) {
          event.preventDefault()
          return
        }
        return run(event, newSessionNoProject)
      }

      // Show the shortcut list.
      if (matchCustom('showShortcuts')) {
        return run(event, () => toggleShortcuts(popupOpen()))
      }

      // Open global search or the command palette.
      if (matchCustom('searchSessions')) {
        if (event.repeat) {
          event.preventDefault()
          return
        }
        return run(event, () => toggleSearch(layerOpen()))
      }

      if (matchCustom('newSession')) {
        return run(event, newSession)
      }
      if (matchCustom('settings')) {
        return run(event, () => openSettings())
      }
      if (matchCustom('toggleSidebar')) {
        return run(event, toggleSidebar)
      }

      // Move to the previous or next session.
      if (matchCustom('previousSession')) {
        return run(event, () => stepSession(-1))
      }
      if (matchCustom('nextSession')) {
        return run(event, () => stepSession(1))
      }

      // In a terminal, leave Mod+L to the selection handler below.
      if (!inTerminal && matchCustom('focusComposer')) {
        return run(event, () => emitAppEvent({ kind: 'focus-composer' }))
      }

      // Toggle or focus the side chat.
      if (matchCustom('sideChat') && view.main.kind === 'session' && !view.settings.open) {
        const { sessionId } = view.main
        const origin = useSessionsStore.getState().byId[sessionId]?.origin
        if (origin !== undefined && origin !== 'subagent') {
          const inside = !!(document.activeElement as HTMLElement | null)?.closest('.kc-rail')
          return run(event, () => toggleSideChatFocus(sessionId, inside))
        }
      }

      // Show the message outline.
      if (
        matchCustom('jumpToMessage') &&
        view.main.kind === 'session' &&
        !view.settings.open &&
        !usedPane() &&
        (!layerOpen() || shown('[data-outline-card]'))
      ) {
        return run(event, () => emitAppEvent({ kind: 'toggle-outline' }))
      }

      // Stash a draft or toggle the current composer's stash tray (Alt+Shift+S).
      if (
        isPromptStashKey(event) &&
        canTriggerPromptStashShortcut({
          inTerminal: focus.inTerminal,
          inCodeEditor: focus.inCodeEditor,
          inTextInput: focus.inTextInput,
          settingsOpen: view.settings.open,
          layerOpen: layerOpen(),
          composerVisible: sessionsShown(view.main) || view.main.kind === 'bot',
        })
      ) {
        return run(event, () => emitAppEvent({ kind: 'stash-prompt' }))
      }

      if (!isMod(event) || event.altKey) return

      if (inTerminal && !isMac) {
        const lower = event.key.toLowerCase()
        const selection = window.getSelection()?.toString() ?? ''
        const allowed =
          (lower === 'l' && !event.shiftKey && Boolean(selection)) ||
          (lower === 'f' && event.shiftKey)
        if (!allowed) return
      }

      // Mod+1 to Mod+9 focus a pane of the split, unless Settings covers it, no pane is there, or a
      // menu is open, such as the account menu, where they pick a host.
      const digit = /^[1-9]$/.test(event.key) ? Number(event.key) - 1 : null
      if (digit !== null && !view.settings.open && !event.shiftKey) {
        if (!paneAt(digit) || layerOpen()) return
        return run(event, () => {
          focusPaneAt(digit)
          focusComposerOfPane()
        })
      }

      const key = event.key.toLowerCase()
      // Find a file in the active Files workspace, even when focus is outside the pane or on a
      // non-editable preview (empty state, rendered Markdown, images, etc.).
      if (
        key === 'p' &&
        !event.shiftKey &&
        !inTerminal &&
        !view.settings.open &&
        !view.searchOpen &&
        !view.shortcutsOpen &&
        !layerOpen()
      ) {
        const panel = activeFilesPanel(
          view,
          useProjectsStore.getState().projects,
          useTasksStore.getState().summaries,
        )
        if (panel) {
          return run(event, () => emitAppEvent({ kind: 'focus-files-search', panel }))
        }
      }
      if (!event.shiftKey) {
        if (key === historyKey(platform)) return run(event, () => toggleHistory(layerOpen()))
        // Leave the key to the browser if the page has nothing to close.
        if (key === 'w') {
          if (closeCurrent()) event.preventDefault()
          return
        }
      }
      // The Files pane's editor keeps Mod+U.
      const editing = focus.inCodeEditor
      if (
        key === 'u' &&
        !event.shiftKey &&
        !editing &&
        sessionsShown(view.main) &&
        !view.settings.open
      ) {
        return run(event, () => emitAppEvent({ kind: 'add-attachments' }))
      }
      // Finding in the focused terminal (Cmd+F on macOS, Ctrl+Shift+F on Windows/Linux).
      if (
        key === 'f' &&
        inTerminal &&
        terminalHost &&
        (isMac ? !event.shiftKey : event.shiftKey) &&
        !view.settings.open &&
        !layerOpen()
      ) {
        const terminalId = terminalHost.getAttribute('data-terminal') || undefined
        return run(event, () => emitAppEvent({ kind: 'find-in-terminal', terminalId }))
      }
      // Finding in the Files pane's Markdown preview when Files holds focus or was used last.
      // Edit mode (`editing`) stays untouched so CodeMirror handles its own search panel.
      if (key === 'f') {
        const lastPane = usedPane()
        const focusedFilesPanel =
          closestElement(event.target, '[data-files-panel]') ??
          closestElement(document.activeElement, '[data-files-panel]')
        const filesPanel =
          focusedFilesPanel ??
          (lastPane?.kind === 'files' ? visibleFilesPanel(lastPane.projectPath) : null)
        const markdownReader = filesPanel ? visibleMarkdownReader(filesPanel) : null
        const target = markdownReader?.dataset.markdownReader ?? ''
        if (
          target !== '' &&
          canTriggerMarkdownPreviewFind({
            shiftKey: event.shiftKey,
            inCodeEditor: editing,
            inTerminal,
            settingsOpen: view.settings.open,
            layerOpen: layerOpen(),
            inFilesPanel: focusedFilesPanel !== null,
            usedFilesPane: lastPane?.kind === 'files',
            hasVisibleMarkdownReader: markdownReader !== null,
          })
        ) {
          return run(event, () => emitAppEvent({ kind: 'find-in-file', target }))
        }
      }
      // The Files editor, terminal and Settings handle their own find shortcuts.
      if (
        key === 'f' &&
        !event.shiftKey &&
        !editing &&
        !inTerminal &&
        view.main.kind === 'session' &&
        !view.settings.open &&
        !usedPane() &&
        !layerOpen()
      ) {
        return run(event, () => emitAppEvent({ kind: 'find-in-session' }))
      }
      if (
        key === 'a' &&
        event.shiftKey &&
        !editing &&
        sessionsShown(view.main) &&
        !view.settings.open
      ) {
        return run(event, () => emitAppEvent({ kind: 'open-add-menu' }))
      }
      // 终端内 Mod+L 询问选中内容（与可自定义的 focusComposer 解耦）。
      if (key === 'l' && !event.shiftKey && inTerminal) {
        return run(event, () => emitAppEvent({ kind: 'ask-selection' }))
      }
    }
    // In the bubble phase, once the Files pane's editor has used the key or left it.
    const onHistoryKey = (event: KeyboardEvent) => {
      if (isShortcutRecordingActive()) return
      if (keepHistoryKey(event, platform)) event.preventDefault()
    }
    // The mouse's back and forward buttons.
    const onMouseUp = (event: MouseEvent) => {
      if ((event.button !== 3 && event.button !== 4) || popupOpen()) return
      event.preventDefault()
      navigateHistory(event.button === 3 ? 'back' : 'forward', 'mouse')
    }
    window.addEventListener('keydown', onKeyDown, true)
    window.addEventListener('keydown', onHistoryKey)
    window.addEventListener('mouseup', onMouseUp)
    return () => {
      window.removeEventListener('keydown', onKeyDown, true)
      window.removeEventListener('keydown', onHistoryKey)
      window.removeEventListener('mouseup', onMouseUp)
    }
  }, [])
}

const BRACKETS: Record<string, 'back' | 'forward'> = {
  BracketLeft: 'back',
  BracketRight: 'forward',
}
const ARROWS: Record<string, 'back' | 'forward'> = { ArrowLeft: 'back', ArrowRight: 'forward' }

/**
 * Back or forward from a key: Cmd+[ and Cmd+] on macOS, Alt+Left and Alt+Right elsewhere. The
 * Files pane's editor keeps them, where they indent or move by syntax, and outside macOS so does
 * a terminal, where they move by a word.
 */
export function historyStep(event: HistoryKeyEvent, platform: string): 'back' | 'forward' | null {
  const step = historyKeys(event, platform)
  if (!step || inCodeEditor(event.target)) return null
  if (platform !== 'darwin' && (event.target as HTMLElement | null)?.closest('[data-terminal]')) {
    return null
  }
  return step
}

/**
 * Whether a history key the page does not step on is still prevented, since macOS's History menu
 * and a browser's Back have the same keys and take any the page leaves: one the Files pane's
 * editor did not use, as in a read-only file, or one typed while an input method composes.
 */
export function keepHistoryKey(
  event: HistoryKeyEvent & Pick<KeyboardEvent, 'isComposing' | 'defaultPrevented'>,
  platform: string,
): boolean {
  if (event.defaultPrevented || !historyKeys(event, platform)) return false
  return event.isComposing || inCodeEditor(event.target)
}

type HistoryKeyEvent = Pick<
  KeyboardEvent,
  'code' | 'metaKey' | 'ctrlKey' | 'altKey' | 'shiftKey' | 'target'
>

/** Back or forward by the keys alone, wherever the focus is. */
function historyKeys(event: HistoryKeyEvent, platform: string): 'back' | 'forward' | null {
  const mac = platform === 'darwin'
  const held = mac ? event.metaKey && !event.altKey : event.altKey && !event.metaKey
  if (!held || event.ctrlKey || event.shiftKey) return null
  return (mac ? BRACKETS : ARROWS)[event.code] ?? null
}

function run(event: KeyboardEvent, action: () => void): void {
  event.preventDefault()
  event.stopPropagation()
  // Only keys held with a modifier or the history's, so never typed text.
  recordAction('shortcut', {
    key: event.key.length === 1 ? event.key.toLowerCase() : event.key,
    mod: isMod(event),
    shift: event.shiftKey,
    alt: event.altKey,
  })
  action()
}

/** Whether the split has a pane at that place; a key for one past it is left to the app. */
function paneAt(index: number): boolean {
  return !!paneOrder(useViewStore.getState().layout)[index]
}

/** Puts the keyboard focus in the focused pane's composer, or in the pane itself for a subagent. */
function focusComposerOfPane(): void {
  const { layout } = useViewStore.getState()
  requestAnimationFrame(() => {
    const pane = document.querySelector<HTMLElement>(
      `[data-split-pane="${CSS.escape(layout.focus)}"]`,
    )
    const composer = pane?.querySelector<HTMLElement>('.cm-content, [contenteditable=true]')
    ;(composer ?? pane)?.focus()
  })
}

function closestElement(target: EventTarget | null, selector: string): Element | null {
  const el = target as { closest?: (s: string) => Element | null } | null
  return typeof el?.closest === 'function' ? el.closest(selector) : null
}

function closestMatch(target: EventTarget | null, selector: string): boolean {
  return closestElement(target, selector) !== null
}

function inCodeEditor(target: EventTarget | null): boolean {
  return closestMatch(target, '[data-code-editor]')
}

function visibleFilesPanel(projectPath: string): HTMLElement | null {
  for (const el of document.querySelectorAll<HTMLElement>('[data-files-panel]')) {
    if (el.dataset.filesPanel !== projectPath) continue
    if (!el.closest('[inert]') && el.checkVisibility({ visibilityProperty: true })) return el
  }
  return null
}

function visibleMarkdownReader(filesPanel: Element): HTMLElement | null {
  for (const el of filesPanel.querySelectorAll<HTMLElement>('[data-markdown-reader]')) {
    if (!el.closest('[inert]') && el.checkVisibility({ visibilityProperty: true })) return el
  }
  return null
}

/**
 * The panel key of the Files workspace currently shown in the active side panel, or null when
 * another page or side pane is shown.
 */
export function activeFilesPanel(
  view: Pick<
    ReturnType<typeof useViewStore.getState>,
    'main' | 'layout' | 'projectPath' | 'sidePane'
  > &
    Partial<
      Pick<
        ReturnType<typeof useViewStore.getState>,
        'terminalPlacement' | 'boardPlacement' | 'retainedSidePanel'
      >
    >,
  projects: ReturnType<typeof useProjectsStore.getState>['projects'],
  tasks: ReturnType<typeof useTasksStore.getState>['summaries'],
): string | null {
  let panel: string | null = null
  if (view.main.kind === 'task') {
    const task = tasks[view.main.taskId]
    if (task && (task.worktreePath ?? task.projectPath)) {
      panel = taskPanel(view.main.taskId)
    }
  } else if (sessionsShown(view.main)) {
    panel = shownPanel(view, projects)
  }
  if (!panel || !hasPanelProject(panel)) return null
  const pane = view.sidePane[panel]
  return pane === 'files' || pane === 'file' ? panel : null
}

const MENU_OPENS_TERMINAL = '[role=menu] [data-accelerator="Ctrl+`"]:not([data-disabled])'

/**
 * Whether a dialog or menu is open, closing included: Esc is its own, and Base UI leaves the event
 * unprevented. Focus can be on the body by then, after the button it went back to was disabled.
 */
export function layerOpen(): boolean {
  return shown('[role=dialog], [role=alertdialog], [role=menu]')
}

/** A dialog other than the Settings modal, which keeps Back, Close and the shortcuts list. */
export function dialogOpen(): boolean {
  return shown('[role=dialog]:not([data-settings-dialog]), [role=alertdialog]')
}

/** A dialog or menu other than the Settings modal. */
export function popupOpen(): boolean {
  return dialogOpen() || shown('[role=menu]')
}

/**
 * Whether one of these shows over the window. The composer keeps its menus and model picker
 * mounted while closed, inert and hidden, and a permission card is a dialog of the thread's own.
 */
function shown(selector: string): boolean {
  const candidates = [
    ...document.querySelectorAll<HTMLElement>(selector),
    ...(queryProtectedOverlayLayers(selector) as HTMLElement[]),
  ]
  return candidates.some(
    (el) =>
      !el.matches('.ui-prc__card') &&
      !el.closest('[inert]') &&
      el.checkVisibility({ visibilityProperty: true }),
  )
}

/**
 * Previous or next row in sidebar order, across Pinned, No project and the projects: a session, a
 * task's page or one of its steps.
 */
function stepSession(delta: -1 | 1): void {
  const view = useViewStore.getState()
  const { byId } = useSessionsStore.getState()
  const tasks = useTasksStore.getState().summaries
  const projectsState = useProjectsStore.getState()
  const order = visibleOrder(
    {
      ...view,
      hosts: sidebarHosts(),
      away: awayHosts(),
      globalPins: useSettingsStore.getState().settings.appearance.sidebarPins === 'global',
      shownBotIds: parseShownProjectBotIds(shownProjectBotIdsKey(useBotsStore.getState().byId)),
    },
    byId,
    projectsState.projects,
    tasks,
    projectsState.noProjects,
    projectsState.projectGroups,
  )
  if (!order.length) return
  const currentId =
    view.main.kind === 'session'
      ? view.main.sessionId
      : view.main.kind === 'task'
        ? view.main.taskId
        : null
  const at = currentId ? order.indexOf(currentId) : -1
  const next = order[(at + delta + order.length) % order.length]!
  const summary = byId[next]
  if (summary) openSession(next, summary.projectPath)
  // A task's row, or a person's step, which has no session and opens its task.
  else openTask(tasks[next] ? next : next.slice(0, next.indexOf('/')))
}
