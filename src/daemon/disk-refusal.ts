// Disk failures the system reports to any command, told in one line rather than with a stack.

const REFUSALS = ['EACCES', 'EPERM', 'EROFS', 'ENOSPC', 'EDQUOT']

/** The system refused a file to any command: its one line says why, and a stack adds nothing. */
export function isDiskRefusal(error: unknown): boolean {
  return error instanceof Error && REFUSALS.includes((error as NodeJS.ErrnoException).code ?? '')
}
