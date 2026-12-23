// Session workspace folder resolution and CLI resume command formatting.
// Mirrors upstream `session-folder.ts` and `session-menu-model.ts::resumeCommand`.
import type { SessionSummary } from '@shared/agent-host'
import { isDefaultAgent } from '@shared/agents'

type ResumeSummary = Pick<
  SessionSummary,
  'agentId' | 'acpSessionId' | 'projectPath' | 'scratch' | 'worktree'
>

/**
 * Returns the effective working directory for a session: its active worktree cwd/path when
 * present and alive, otherwise its project path (empty for scratch sessions without a folder).
 */
export function sessionFolderOf(
  summary: Pick<SessionSummary, 'projectPath' | 'scratch' | 'worktree'>,
): string | null {
  const wt = summary.worktree
  if (wt && wt.path && wt.state !== 'removed' && wt.state !== 'gone') {
    const dir = wt.cwd && wt.cwd.length > 0 ? wt.cwd : wt.path
    return dir.length > 0 ? dir : null
  }
  if (summary.scratch) return null
  return summary.projectPath && summary.projectPath.length > 0 ? summary.projectPath : null
}

function quotePosix(arg: string): string {
  return /^[\w@%+=:,./-]+$/.test(arg) ? arg : `'${arg.replace(/'/g, `'\\''`)}'`
}

function quoteWindows(arg: string): string {
  return /^[\w@%+=:,./\\-]+$/.test(arg) ? arg : `"${arg.replace(/"/g, '""')}"`
}

/**
 * Formats the CLI command that resumes the session in its harness's own CLI, quoted for the
 * session host's shell based on its folder path style. Returns `null` when the harness has no
 * resume CLI command, is a custom added agent, has no saved `acpSessionId`, or has no folder.
 */
export function buildResumeCommand(
  summary: ResumeSummary,
  folderOverride?: string | null,
): string | null {
  const id = summary.acpSessionId
  if (!id || !isDefaultAgent(summary.agentId)) return null
  const folder = folderOverride !== undefined ? folderOverride : sessionFolderOf(summary)
  if (!folder) return null
  const windows = /^[a-z]:[\\/]/i.test(folder) || folder.startsWith('\\\\')
  const quote = windows ? quoteWindows : quotePosix
  // cmd's cd keeps the shell's drive and refuses a UNC path; pushd handles both.
  const cd = `${windows ? 'pushd' : 'cd'} ${quote(folder)} && `
  switch (summary.agentId) {
    case 'claude-code':
      return `${cd}claude --resume ${quote(id)}`
    case 'codex':
      return `${cd}codex resume ${quote(id)}`
    default:
      return null
  }
}
