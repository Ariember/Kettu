import { useEffect } from 'react'
import { emitAppEvent } from '@renderer/app/events'
import { openBotChat } from '@renderer/features/bots/open-bot-chat'
import { recordAction, watchNavigation } from '@renderer/lib/action-log'
import { openReport } from '@renderer/stores/report'
import { revealMessage } from '@renderer/stores/reveal'
import { useSessionsStore } from '@renderer/stores/sessions'
import { checkForUpdates } from '@renderer/stores/updates'
import { useTasksStore } from '@renderer/stores/tasks'
import {
  openRoutines,
  openSession,
  openSettings,
  openSettingsRow,
  openTask,
  openUsage,
  type SettingsSection,
} from '@renderer/stores/view'

/** Records where the window goes, for the log. */
export function useActionLog(): void {
  useEffect(() => watchNavigation(), [])
}

/** Opens the target of a notification, push message or problem recording. */
export function useAppCommands(): void {
  useEffect(
    () =>
      window.kettu.app.onCommand((command) => {
        recordAction(`command.${command.kind}`)
        switch (command.kind) {
          case 'open-settings':
            if (command.section && command.row) {
              openSettingsRow(command.section as SettingsSection, null, command.row)
            } else {
              openSettings((command.section as SettingsSection | undefined) ?? null)
            }
            if (command.section === 'about') void checkForUpdates()
            break
          case 'open-session': {
            const summary = useSessionsStore.getState().byId[command.sessionId]
            if (!summary) break
            const entryId = command.entryId ?? null
            if (summary.origin === 'bot_main' && !summary.archivedAt && summary.bot?.botId) {
              openBotChat(summary.bot.botId, summary.id, entryId)
              break
            }
            openSession(summary.id, summary.projectPath)
            if (entryId) {
              revealMessage({ sessionId: summary.id, entryId, pos: null })
              requestAnimationFrame(() =>
                emitAppEvent({ kind: 'reveal-entry', sessionId: summary.id, entryId }),
              )
            }
            break
          }
          case 'open-routines':
            openRoutines()
            break
          case 'open-usage':
            openUsage()
            break
          case 'open-task':
            if (useTasksStore.getState().summaries[command.taskId]) openTask(command.taskId)
            break
          case 'report-problem':
            void openReport(
              command.span
                ? {
                    origin: 'recording',
                    range: { kind: 'span', ...command.span },
                    extras: ['verbose'],
                  }
                : {},
            )
            break
        }
      }),
    [],
  )
}
