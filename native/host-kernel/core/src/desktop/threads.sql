-- Empty thread store. Verified against schemaAt in src/agent-host/threads/db.test.ts.
CREATE TABLE threads (
    session_id     TEXT PRIMARY KEY,
    agent_id       TEXT NOT NULL,
    acp_session_id TEXT NOT NULL,
    session_json   TEXT NOT NULL,
    next_pos       INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
  ) STRICT;

CREATE TABLE entries (
    session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
    pos        INTEGER NOT NULL,
    turn       INTEGER NOT NULL,
    entry_id   TEXT NOT NULL,
    kind       TEXT NOT NULL,
    json       TEXT NOT NULL, json_zstd BLOB,
    PRIMARY KEY (session_id, pos)
  ) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX entries_by_id ON entries (session_id, entry_id);

CREATE INDEX entries_by_kind ON entries (session_id, kind, pos);

CREATE TABLE blobs (
    session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
    hash       TEXT NOT NULL,
    mime       TEXT NOT NULL,
    data       BLOB NOT NULL,
    PRIMARY KEY (session_id, hash)
  ) STRICT, WITHOUT ROWID;

CREATE TABLE artifacts (
    id         TEXT PRIMARY KEY,
    project    TEXT NOT NULL,
    title      TEXT NOT NULL,
    head       INTEGER NOT NULL,
    session_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    deleted_at INTEGER
  , seen INTEGER, owner_account_id TEXT) STRICT;

CREATE INDEX artifacts_by_project ON artifacts (project, updated_at);

CREATE TABLE artifact_versions (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    n           INTEGER NOT NULL,
    size        INTEGER NOT NULL,
    pages       INTEGER NOT NULL,
    author      TEXT,
    note        TEXT,
    created_at  INTEGER NOT NULL, batch_id TEXT,
    PRIMARY KEY (artifact_id, n)
  ) STRICT, WITHOUT ROWID;

CREATE TABLE routine_runs (
    routine_id TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    run_id     TEXT NOT NULL,
    session_id TEXT,
    status     TEXT NOT NULL,
    json       TEXT NOT NULL,
    PRIMARY KEY (routine_id, seq)
  ) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX routine_runs_by_id ON routine_runs (run_id);

CREATE TABLE outline_titles (
    session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
    pos        INTEGER NOT NULL,
    title      TEXT NOT NULL,
    PRIMARY KEY (session_id, pos)
  ) STRICT, WITHOUT ROWID;

CREATE TABLE artifact_files (
    artifact_id TEXT NOT NULL,
    n           INTEGER NOT NULL,
    path        TEXT NOT NULL,
    hash        TEXT NOT NULL,
    size        INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, n, path),
    FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;

CREATE INDEX artifact_files_by_hash ON artifact_files (hash);

CREATE TABLE artifact_threads (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    id          TEXT NOT NULL,
    anchor      TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    resolved_at INTEGER,
    sent_at     INTEGER,
    sent_to     TEXT, changed_at INTEGER, changed_by TEXT, batch_id TEXT, before_version INTEGER, after_version INTEGER,
    PRIMARY KEY (artifact_id, id)
  ) STRICT, WITHOUT ROWID;

CREATE TABLE artifact_comments (
    artifact_id TEXT NOT NULL,
    thread_id   TEXT NOT NULL,
    n           INTEGER NOT NULL,
    person      TEXT NOT NULL,
    session_id  TEXT,
    body        TEXT NOT NULL,
    created_at  INTEGER NOT NULL, sent_at INTEGER, sent_to TEXT, sent_batch_id TEXT,
    PRIMARY KEY (artifact_id, thread_id, n),
    FOREIGN KEY (artifact_id, thread_id)
      REFERENCES artifact_threads (artifact_id, id) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;

CREATE TABLE artifact_runtime (
    artifact_id  TEXT NOT NULL,
    n            INTEGER NOT NULL,
    capabilities TEXT NOT NULL,
    runtime      INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, n),
    FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;

CREATE TABLE artifact_data (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    collection  TEXT NOT NULL,
    doc_id      TEXT NOT NULL,
    json        TEXT NOT NULL,
    size        INTEGER NOT NULL,
    version     INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, collection, doc_id)
  ) STRICT, WITHOUT ROWID;

CREATE TABLE artifact_data_totals (
    artifact_id TEXT PRIMARY KEY REFERENCES artifacts (id) ON DELETE CASCADE,
    bytes       INTEGER NOT NULL,
    seq         INTEGER NOT NULL
  ) STRICT;

CREATE TABLE artifact_consents (
    artifact_id TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    capability  TEXT NOT NULL,
    granted_at  INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, capability)
  ) STRICT, WITHOUT ROWID;

CREATE TABLE artifact_types (
    artifact_id TEXT NOT NULL,
    n           INTEGER NOT NULL,
    type        TEXT NOT NULL,
    format      INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, n),
    FOREIGN KEY (artifact_id, n) REFERENCES artifact_versions (artifact_id, n) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;

CREATE TABLE workflow_tasks (
    task_id      TEXT PRIMARY KEY,
    project_path TEXT NOT NULL,
    status       TEXT NOT NULL,
    updated_at   INTEGER NOT NULL,
    json         TEXT NOT NULL
  ) STRICT, WITHOUT ROWID;

CREATE TABLE origins (
    session_id TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    text       TEXT NOT NULL,
    json       TEXT NOT NULL,
    PRIMARY KEY (session_id, seq)
  ) STRICT, WITHOUT ROWID;

CREATE TABLE set_aside (
    session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
    pos        INTEGER NOT NULL,
    entry_id   TEXT NOT NULL,
    json       TEXT NOT NULL,
    PRIMARY KEY (session_id, pos)
  ) STRICT, WITHOUT ROWID;

CREATE INDEX artifacts_by_owner ON artifacts (owner_account_id);

CREATE TABLE autofix_watches (
  pr_url TEXT PRIMARY KEY,
  project_path TEXT NOT NULL,
  owner TEXT NOT NULL,
  repo TEXT NOT NULL,
  number INTEGER NOT NULL,
  head_branch TEXT NOT NULL,
  base_branch TEXT NOT NULL,
  phase TEXT NOT NULL,
  last_head_sha TEXT,
  last_review_id TEXT,
  last_trigger_digest TEXT,
  pushed_sha TEXT,
  fail_count INTEGER NOT NULL DEFAULT 0,
  attempt_count INTEGER NOT NULL DEFAULT 0,
  halt_reason TEXT,
  summary TEXT,
  session_id TEXT,
  worktree_isolated INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX idx_autofix_project ON autofix_watches(project_path);

CREATE INDEX idx_autofix_phase ON autofix_watches(phase);

CREATE TABLE maintenance_state (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at INTEGER NOT NULL
  ) STRICT, WITHOUT ROWID;

CREATE TABLE artifact_comment_batches (
    artifact_id         TEXT NOT NULL REFERENCES artifacts (id) ON DELETE CASCADE,
    id                  TEXT NOT NULL,
    sent_by             TEXT NOT NULL,
    session_id          TEXT NOT NULL,
    note                TEXT,
    before_version      INTEGER NOT NULL,
    after_version       INTEGER,
    status              TEXT NOT NULL,
    created_at          INTEGER NOT NULL,
    ended_at            INTEGER,
    review_dismissed_at INTEGER,
    PRIMARY KEY (artifact_id, id)
  ) STRICT, WITHOUT ROWID;

CREATE INDEX artifact_comment_batches_by_session
    ON artifact_comment_batches (session_id, status);

CREATE TABLE artifact_comment_batch_items (
    artifact_id     TEXT NOT NULL,
    batch_id        TEXT NOT NULL,
    seq             INTEGER NOT NULL,
    thread_id       TEXT NOT NULL,
    outcome         TEXT NOT NULL,
    changed_version INTEGER,
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, batch_id, thread_id),
    FOREIGN KEY (artifact_id, batch_id)
      REFERENCES artifact_comment_batches (artifact_id, id) ON DELETE CASCADE
  ) STRICT, WITHOUT ROWID;

CREATE TABLE blob_refs (
    session_id TEXT NOT NULL REFERENCES threads (session_id) ON DELETE CASCADE,
    hash       TEXT NOT NULL,
    mime       TEXT NOT NULL,
    size       INTEGER NOT NULL,
    PRIMARY KEY (session_id, hash)
  ) STRICT, WITHOUT ROWID;

CREATE INDEX blob_refs_by_hash ON blob_refs (hash);

PRAGMA user_version = 20;
