PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS episodes (id TEXT PRIMARY KEY, revision INTEGER NOT NULL, document TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (id INTEGER PRIMARY KEY CHECK(id=1), document TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS jobs (
 id TEXT PRIMARY KEY, episode_id TEXT NOT NULL REFERENCES episodes(id),
 operation TEXT NOT NULL, fingerprint TEXT NOT NULL, state TEXT NOT NULL,
 attempts INTEGER NOT NULL DEFAULT 0, next_attempt INTEGER NOT NULL DEFAULT 0,
 document TEXT NOT NULL, UNIQUE(episode_id, operation, fingerprint)
);
CREATE INDEX IF NOT EXISTS jobs_due ON jobs(state,next_attempt);
PRAGMA user_version = 1;

CREATE TABLE IF NOT EXISTS squarespace_templates (collection_id TEXT PRIMARY KEY, item_id TEXT NOT NULL, document TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS sync_diagnostics (
 id INTEGER PRIMARY KEY, recorded_at TEXT NOT NULL, episode_id TEXT NOT NULL,
 operation TEXT NOT NULL, event TEXT NOT NULL, details TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS episode_removals (episode_id TEXT PRIMARY KEY REFERENCES episodes(id) ON DELETE CASCADE);

CREATE TABLE IF NOT EXISTS shorts (id TEXT PRIMARY KEY, published_at TEXT NOT NULL, document TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS shorts_state (key TEXT PRIMARY KEY, value TEXT NOT NULL);
