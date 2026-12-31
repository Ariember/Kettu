// Shared identifier pattern for file-backed library items (commands, roles, workflows, servers).

/** Valid item slug/name: alphanumeric endpoints with letters, digits, `.`, `_`, or `-` inside. */
export const RESOURCE_ITEM_NAME = /^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,62}[A-Za-z0-9])?$/
