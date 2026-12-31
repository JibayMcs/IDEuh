-- Schéma de .ideuh/ideuh.db, user_version = 15

CREATE INDEX graph_events_graph ON graph_events (graph_id, id);

CREATE INDEX graph_media_graph ON graph_media (graph_id, node_id);

CREATE INDEX reviews_task ON reviews (task_id, id);

CREATE INDEX runs_repo_status ON runs (repo, status);

CREATE INDEX turns_graph ON turns (graph_id, node_id);

CREATE INDEX turns_task ON turns (task_id);

CREATE INDEX verifications_task ON verifications (task_id, id);

CREATE TABLE gate_baselines (
         sha TEXT NOT NULL,
         gate TEXT NOT NULL,
         command TEXT NOT NULL,
         failed INTEGER NOT NULL,
         failures TEXT NOT NULL,
         at INTEGER NOT NULL,
         PRIMARY KEY (sha, gate)
     );

CREATE TABLE graph_events (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         graph_id INTEGER NOT NULL,
         node_id TEXT,
         at INTEGER NOT NULL,
         kind TEXT NOT NULL,
         text TEXT NOT NULL
     );

CREATE TABLE graph_media (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         graph_id INTEGER NOT NULL,
         node_id TEXT NOT NULL,
         at INTEGER NOT NULL,
         file TEXT NOT NULL,
         source TEXT NOT NULL,
         tool TEXT NOT NULL,
         size INTEGER NOT NULL,
         hash TEXT NOT NULL,
         read INTEGER NOT NULL DEFAULT 0,
         written INTEGER NOT NULL DEFAULT 0,
         received INTEGER NOT NULL DEFAULT 0,
         seen INTEGER NOT NULL DEFAULT 0
     );

CREATE TABLE graph_nodes (
         graph_id INTEGER NOT NULL,
         node_id TEXT NOT NULL,
         position INTEGER NOT NULL,
         spec TEXT NOT NULL,
         model TEXT,
         state TEXT NOT NULL,
         attempts INTEGER NOT NULL DEFAULT 0,
         message TEXT,
         task_id TEXT, output TEXT, x REAL, y REAL, pid INTEGER, executor TEXT, review TEXT, instruction TEXT, pause_after INTEGER NOT NULL DEFAULT 0,
         PRIMARY KEY (graph_id, node_id)
     );

CREATE TABLE graphs (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         title TEXT NOT NULL,
         objective TEXT NOT NULL,
         summary TEXT NOT NULL,
         status TEXT NOT NULL,
         config TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         message TEXT
     , dismissed TEXT NOT NULL DEFAULT '[]');

CREATE TABLE reviews (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         task_id TEXT NOT NULL,
         at INTEGER NOT NULL,
         fingerprint TEXT NOT NULL,
         model TEXT NOT NULL,
         review TEXT NOT NULL
     );

CREATE TABLE run_items (
         run_id INTEGER NOT NULL,
         task_id TEXT NOT NULL,
         position INTEGER NOT NULL,
         status TEXT NOT NULL,
         message TEXT,
         results TEXT,
         sha TEXT,
         updated_at INTEGER NOT NULL, base TEXT,
         PRIMARY KEY (run_id, task_id)
     );

CREATE TABLE run_verifications (
         run_id INTEGER NOT NULL,
         tree TEXT NOT NULL,
         gates TEXT NOT NULL,
         at INTEGER NOT NULL,
         PRIMARY KEY (run_id, tree)
     );

CREATE TABLE runs (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         number INTEGER NOT NULL,
         branch TEXT NOT NULL,
         target TEXT NOT NULL,
         base_sha TEXT NOT NULL,
         status TEXT NOT NULL,
         created_at INTEGER NOT NULL,
         closed_at INTEGER
     , repo TEXT NOT NULL DEFAULT '');

CREATE TABLE sqlite_sequence(name,seq);

CREATE TABLE tasks (
             id TEXT PRIMARY KEY,
             slug TEXT NOT NULL UNIQUE,
             title TEXT NOT NULL,
             prompt TEXT NOT NULL,
             base_branch TEXT,
             base_sha TEXT NOT NULL,
             model TEXT,
             autonomy TEXT NOT NULL,
             session_id TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             removed_at INTEGER
     , attempts INTEGER NOT NULL DEFAULT 0, needs_human INTEGER NOT NULL DEFAULT 0, executor TEXT NOT NULL DEFAULT 'claude', executor_session TEXT, repo TEXT NOT NULL DEFAULT '');

CREATE TABLE turns (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         kind TEXT NOT NULL,
         graph_id INTEGER,
         node_id TEXT,
         task_id TEXT,
         executor TEXT NOT NULL,
         model TEXT,
         started_at INTEGER NOT NULL,
         ended_at INTEGER,
         outcome TEXT,
         cost_usd REAL,
         input_tokens INTEGER,
         output_tokens INTEGER,
         num_turns INTEGER
     );

CREATE TABLE verifications (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         task_id TEXT NOT NULL,
         at INTEGER NOT NULL,
         fingerprint TEXT NOT NULL,
         passed INTEGER NOT NULL,
         results TEXT NOT NULL
     );
