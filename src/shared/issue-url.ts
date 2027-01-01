// Links to the code repository's issue forms.

const NEW_ISSUE_URL = 'https://github.com/Ariember/Oinas/issues/new'

/**
 * The bug report form with nothing but the version and system filled in, or empty until they are
 * known. The web client has a version of its own next to its host's: `webVersion` is undefined in
 * the desktop app and null in a web client that does not know it. The version names the client,
 * since a link cannot pick the form's app.
 */
export function bugIssueUrl(
  info: { version: string; system: string } | null,
  webVersion?: string | null,
): string {
  const query = new URLSearchParams({ template: 'bug.yml' })
  if (info) {
    query.set(
      'version',
      webVersion === undefined
        ? info.version
        : `${webVersion ? `${webVersion} ` : ''}(web client), host ${info.version}`,
    )
    query.set('os', info.system)
  }
  return `${NEW_ISSUE_URL}?${query}`
}

/** The code repository's feature request form. */
export const FEATURE_ISSUE_URL = `${NEW_ISSUE_URL}?template=feature.yml`
