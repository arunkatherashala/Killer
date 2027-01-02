# dbdoc

Database connections without the runbook. One command opens the Kubernetes tunnel, fetches the
credentials, checks TLS and logs in. Another runs a **read-only** query, and targets you mark
`"access": "write"` can also change data, with a preview first. `dbdoc doctor` tells you what is
broken and how to fix it.

```text
$ dbdoc doctor
[ ok ] config: ./dbdoc.json (5 targets)
[ ok ] aws: /usr/local/bin/aws
[ ok ] kubectl: /usr/local/bin/kubectl
[FAIL] aws profile my-dev-profile: aws sts get-caller-identity failed: Token has expired
       fix: aws sso login --profile my-dev-profile
[ ok ] kube dev-cluster: reachable, port-forward allowed

$ dbdoc query orders-dev "select status, count(*) from orders group by 1"
status  | count
--------+------
open    | 12
shipped | 873
(2 rows)
```

dbdoc is written in Killer and runs on the Killer runtime.

## Features

- **Many databases, one tool**: PostgreSQL, MySQL / MariaDB, SQLite, DuckDB (including Parquet,
  CSV and JSON files), Redis, Amazon Athena, MongoDB / Amazon DocumentDB, Amazon DynamoDB, Elasticsearch / OpenSearch,
  ClickHouse and Microsoft SQL Server, either direct or through
  `kubectl port-forward`. Each one is a small driver, so new databases plug in the same way.
- **Per-person overrides**: a sibling `*.local.json` is merged over the shared config. A team can
  commit `dbdoc.json` while each person keeps their own AWS profiles, ports and paths out of git.
- **Credentials that never touch disk**: environment variables, AWS Secrets Manager or RDS IAM
  tokens. They are fetched at connect time and never printed or saved.
- **Verified TLS**: certificate and host-name checks, including through a tunnel. The certificate
  is checked against the real server name, not `127.0.0.1`.
- **Read-only by default, enforced twice**: a statement guard rejects writes, multiple statements, and
  writes hidden in a CTE or `SELECT ... INTO`. Then the database itself refuses writes:
  PostgreSQL and MySQL queries run inside a read-only transaction, and SQLite and DuckDB files are
  opened read-only. Redis only accepts an allowlist of read commands (`KEYS` is refused because it
  blocks the server; use `SCAN`). MongoDB only runs `find`, `aggregate` (without `$out` or
  `$merge`, also inside `$lookup`/`$facet`), `countDocuments`, `distinct`, index and stats reads.
  DynamoDB only runs one PartiQL `SELECT`. Elasticsearch / OpenSearch only run read APIs (`_search`,
  `_count`, `_cat`, `_mapping`, `_cluster/health`, SQL ...); PUT, DELETE, `_bulk`, `*_by_query` and
  `scroll` are refused. ClickHouse only runs `SELECT`, `WITH`, `SHOW`, `DESCRIBE`, `EXPLAIN` and
  `EXISTS` (no table functions that reach outside the server, such as `url()`, `s3()` or `remote()`),
  and every request carries `readonly=1`. SQL Server only runs `SELECT`, `WITH` and read-only system
  procedures (`sp_help`, `sp_helptext`, `sp_columns`, `sp_who`, ...), inside a transaction that is
  always rolled back.
- **Write access, when you ask for it**: a target with `"access": "write"` accepts changes through
  `dbdoc exec` and the UI *Write mode* switch. Nothing is saved until you commit: PostgreSQL, MySQL,
  SQLite, DuckDB and SQL Server run the change inside a transaction and roll it back, so you see the
  real number of rows affected first. ClickHouse, MongoDB, Redis, DynamoDB and Elasticsearch /
  OpenSearch have no rollback, so the preview runs nothing and, where it can, shows an estimate
  (for example `countDocuments` for a `deleteMany` filter, or `_count` for a `_delete_by_query`).
  Dangerous changes (`DROP`, `TRUNCATE`, `DELETE`/`UPDATE` without `WHERE`, `FLUSHALL`,
  `deleteMany({})`, deleting an index, ...) also need the target name typed as a confirmation.
  Changes are recorded in the activity log. The database user's own grants still decide what is
  allowed, and Athena and KORE targets stay read-only.
- **Grid editing** (UI, Write mode): double-click a cell to change it. Edited cells are marked, and
  *Review changes* shows the `UPDATE ... WHERE <primary key> = ...` statements before the same
  preview and commit. Only tables with a primary key that the query returns can be edited
  (PostgreSQL, MySQL, SQLite, DuckDB and SQL Server).
- **MongoDB and DocumentDB**: write queries the way you do in mongosh:
  `db.orders.find({status: "open"}).sort({_id: -1}).limit(50)`, `db.orders.aggregate([...])`,
  `db.orders.countDocuments({})`, `show dbs`, `show collections` and `use mydb; ...`. ObjectId,
  ISODate, NumberLong and NumberDecimal values are understood. It uses a native driver
  (SCRAM-SHA-1/256 login and TLS with a CA file such as the AWS RDS `global-bundle.pem`).
  Collections are listed per database; fields come from a 200-document sample with their types
  and how often each is present. The UI shows results as a grid or as documents, like Compass.
- **Elasticsearch and OpenSearch**: write requests as in the Kibana / OpenSearch Dashboards console
  (`GET orders/_search` and the JSON body on the next lines, relaxed syntax allowed), or plain SQL
  (`SELECT status, count(*) FROM orders GROUP BY status`) through the cluster's SQL plugin. Hits show
  as documents; with `"size": 0` aggregations come back as rows (one per bucket, nested buckets
  flattened). Indices, aliases and data streams are listed; fields come from the mapping (with
  sub-fields like `status.keyword`). Explain shows the Lucene query with hints, and Explain (analyze)
  profiles each shard. The Monitor tab shows cluster status, nodes, heap, CPU, searches/s,
  indexing/s, unassigned shards and disk free, with the running searches. Login with a user and
  password, an API key (`"auth": {"type": "env", "var": "ES_KEY", "scheme": "apikey"}`), or
  `{"type": "aws_sigv4"}` for Amazon OpenSearch Service (signed with the target's AWS profile).
- **ClickHouse**: over the HTTP interface (port 8123, or HTTPS on 8443 with `tls.mode` `require`),
  with the SQL in the request body and `FORMAT JSON`. The user and password go in the
  `X-ClickHouse-User` / `X-ClickHouse-Key` headers, never in the URL, and the password is not sent
  over plain HTTP except to `localhost`, a tunnel or `tls.mode` `disable`. The server caps the rows
  (`max_result_rows`) and the run time (`max_execution_time`); users whose profile is already
  read-only get their queries without settings. Tables come from `system.tables`, columns from
  `system.columns`; the inspector shows the engine, sorting and partition keys, skipping indexes,
  parts and the `CREATE TABLE`. Explain shows `EXPLAIN indexes = 1`, Explain (analyze) adds
  `EXPLAIN PIPELINE`. The Monitor tab shows running queries, connections, memory, selects/inserts
  per second, failed queries, parts and disk use, plus p95 time and errors from `system.query_log`
  when query logging is on.
- **SQL Server**: through the `sqlcmd` tool (go-sqlcmd or the ODBC one; `dbdoc doctor` checks it
  and tells you how to install it). The password goes in the `SQLCMDPASSWORD` environment
  variable, never on the command line; a target without `user` uses Windows login (`-E`).
  `tls.mode` `require` encrypts and checks the certificate (set `"trust_server_certificate": true`
  in `tls` to skip the check). Tables and columns come from `INFORMATION_SCHEMA`; the inspector
  shows keys, indexes, foreign keys both ways, row counts and sizes. Explain shows the estimated
  plan (`SET SHOWPLAN_TEXT ON`, the query is not run); Explain (analyze) runs it with
  `SET STATISTICS PROFILE ON` and rolls it back. The Monitor tab shows batch requests, compilations,
  transactions, connections, sessions, blocked processes, page life expectancy, buffer cache hit
  ratio, memory, deadlocks, database size and the top waits. It needs `VIEW SERVER STATE`.
- **DynamoDB**: PartiQL queries such as `SELECT * FROM "orders" WHERE "pk" = 'a1'`, through the
  AWS CLI with the target's profile and region (or `endpoint` for DynamoDB Local). Results
  page through `NextToken` and show the read capacity used. Fields come from the key schema
  plus a 200-item sample; the inspector shows item count, size, billing mode, capacity, keys,
  GSIs/LSIs and the table definition. Explain tells a key Query from a full Scan and names an
  index that would help. The Monitor tab shows CloudWatch read/write units, throttles, errors
  and latency for the region (needs `cloudwatch:GetMetricData`).
- **Background tunnels**: started once, reused by later commands, and listed and stopped with
  `dbdoc tunnel`.
- **Desktop tools**: `connect --gui` opens DBeaver (SQL databases) or MongoDB Compass with the
  connection filled in. The password is never put on the command line.
- **Output**: aligned tables, `--json`, or `--csv`.
- **Save results to a file**: `--out result.kore` writes a typed, compressed columnar
  KORE file. Nulls and text are kept exactly, so a big extract is smaller
  than CSV and Killer scripts can read it back with `kore2_read`. `--out` also writes `.csv`,
  `.json`, `.xlsx` (Excel), `.parquet` and `.sql` (one `INSERT` per row).
- **Web UI**: `dbdoc ui` opens a local page in your browser. You can pick a target, browse
  tables and columns, run queries, sort and filter the results, save them to Downloads, run doctor,
  and stop tunnels. It is read-only unless you switch on *Write mode* for a write target, and it is
  only reachable from your own machine.
- **UI look and navigation**: a Home page with target cards, sparklines, KPIs and an activity
  feed; a command palette (Ctrl+K) with fuzzy search over commands, targets, tables and history;
  themes (Light, Dark, Midnight, High contrast, System) with compact density and reduced motion
  (Alt+T; follows the OS setting until you choose). Home and Monitor refresh themselves with a
  *Live* pill (countdown, interval, click to pause; it waits while the tab is hidden), loading
  boxes show skeletons, and actions confirm with toasts. The layout adapts to phones and tablets:
  up to 1024px wide the view tabs and the targets/tables sidebar move into a slide-out menu
  (hamburger button), panels stack and wide tables scroll inside their own box.
- **ER diagram** (UI, ER diagram tab): the tables and foreign keys of a target drawn as cards with
  crow's-foot edges. You can drag, pan, zoom, fit, use the minimap and search, double-click a table
  to query it, and export SVG or PNG. Card positions are remembered.
- **Charts** (UI, *Chart* above a result, Alt+C): bar, horizontal bar, line, area, pie, donut and
  scatter, with X/Y, aggregation, top-N, tooltips and PNG/SVG export.
- **Discover** (UI, Discover button, or `dbdoc init --scan`): tick AWS profiles and kube contexts,
  scan, review the databases found (RDS/Aurora, DocumentDB, DynamoDB, OpenSearch, database services
  in kube) and add only the ones you choose. Existing targets are never changed, and the previous
  config is kept as `.bak`. Aurora clusters are added on their reader endpoint, with the writer
  endpoint kept as `writer_host`; the AWS RDS CA bundle is downloaded once so TLS is verified.
- **Monitoring** (UI, Monitor tab): live health panels with sparklines, polled every 5-60 s.
  PostgreSQL shows connections vs the maximum, active and idle-in-transaction sessions, lock
  waits, the longest running query, commits/rollbacks per second, cache hit, rows read/written
  per second, temp files, deadlocks, database size and the sessions doing work now. MySQL,
  Redis and MongoDB have their own sets (queries/s, buffer pool or keyspace hit rate, memory,
  clients, operations per second, network...). MongoDB needs the `clusterMonitor` role for these.
  The monitor keeps one connection open per target, so after the first sample each one costs a
  single round trip.
- **Activity graphs** (Monitor tab): requests over time (ok vs errors), p50/p95 response time,
  per-target totals and the slowest queries, from 15 minutes up to 30 days.
- **Logs** (UI, Logs tab): every query, export, connection test and table browse from the CLI and
  the UI is recorded with its time, target, duration, rows and error. Filter by time, target,
  action, status or text, follow it live, open a query again, or save the log as KORE, CSV or JSON.
- **Table inspector** (UI, *Details* next to a table): columns with primary key, default and
  comment; indexes with size and scan count; foreign keys both ways; size and row estimates; and
  the generated `CREATE TABLE`. PostgreSQL, MySQL, SQLite and DuckDB. All catalog reads share one
  read-only connection, and if one section fails the others still show.
- **Relations diagram**: the tables this one references and the tables that reference it, drawn
  around it. Click a table to open it.
- **Column profile** (UI, *Profile*): reads the first rows (5,000 by default, up to 50,000) and
  shows per column the nulls, distinct count, min/max/mean, text lengths and most common values,
  like the Compass schema view.
- **Visual EXPLAIN**: the *Explain* button shows the plan as a graph (Graph/Text toggle) with
  cost and time bars, and
  warns about full scans that keep few rows, sorts that spill to disk and row estimates that are
  far off. *analyze* runs the query for real timings (PostgreSQL in a read-only transaction).
  MySQL, SQLite, DuckDB and Athena plans are shown too.
- **Editor help**: table and column autocomplete that knows aliases (Ctrl+Space), a SQL formatter
  (Ctrl+Shift+F), and *Run* runs only the selected text when there is a selection.
- **Query tabs and saved queries**: several query tabs per target, each keeping its own result;
  *Saved* (or Ctrl+S) keeps named queries in your browser to open again later.
- **Results**: click a cell to see the whole value (JSON is shown as a tree), click a row number
  to see the row as JSON, and copy the rows shown as TSV, JSON, `INSERT`s or a Markdown table.
- **Alerts** (Monitor tab): click a panel title to set a limit, for example connections above 80
  or cache hit below 95 (`<95`). A crossed limit turns the panel red, shows a banner and a
  desktop notification. Monitoring keeps running in the background while alerts are set.

### Intelligence features

- **Schema diff, snapshots and time travel** (`dbdoc snapshot/snapshots/diff`, UI *Schema* tab):
  compare two targets, or a target with a saved snapshot. You get a color-coded change list and
  the migration SQL. The timeline shows how a schema changed from one snapshot to the next.
- **AI assistant** (`dbdoc ask`, UI *Ask AI*): ask a question, explain and speed up a query, or
  fix a failing query. The assistant sees only the target's schema (names, types, keys, row
  counts); it sees sample rows only when `ai.send_samples` is `true`. Every table and column in
  the answer is checked against the real schema. The SQL goes into a new query tab and never runs
  by itself, unless you pass `--execute` on the CLI.
- **Federated query** (`dbdoc fed`, UI *across targets*): one read-only SQL across databases.
  Write `@target.table`, `@target.schema.table` or `@target:(native query)` after FROM/JOIN.
  Each source is read (up to 100,000 rows) and then joined locally in DuckDB.
- **Blast radius** (`dbdoc blast`, and shown under every write preview in the UI): before a write
  runs, see the rows it changes, the foreign key cascades (recursively), the views that depend on
  the table, the lock it takes, and a risk level. It can also give you a rollback script that puts
  the touched rows back. When the risk is high, Commit asks you once more.
- **Index lab** (`dbdoc indexlab`, UI *Index lab*): suggests indexes from the query plan.
  `--measure` proves the gain. On SQLite/DuckDB with `--allow-local-index`, each index is really
  built in a transaction, timed, and rolled back. On servers it uses hypothetical indexes (hypopg)
  when available, otherwise planner estimates; nothing is created.
- **Root cause** (`dbdoc diagnose`, Monitor *Root cause*): PostgreSQL and MySQL. Checks blocking
  chains, long and idle transactions, the top queries (pg_stat_statements), missing indexes, dead
  rows, cache hit and connections, and ranks the findings, worst first. `--cloudwatch MINUTES`
  adds the RDS/Aurora CloudWatch metrics for that window.
- **PII radar** (`dbdoc pii`, UI *PII scan*): samples every table and finds SSNs, cards (Luhn
  checked), IBANs, emails, phones, IPs, birth dates and more. Only masked values are shown. Tick
  *mask PII* in the query bar to mask results before they reach the page.
- **Workload replay** (`dbdoc replay`, UI *Replay*): runs the read queries recorded in the
  activity log again on a target and compares their p50/p95 with the recorded times, to catch
  regressions after a migration or upgrade. Writes are never replayed.

### Warehouses: Trino / Presto, Snowflake, BigQuery, Databricks SQL

dbdoc talks to these over their REST APIs, so no client library or driver needs installing. Queries are
read-only (SELECT / WITH / SHOW / DESCRIBE / EXPLAIN). Tokens come from an environment variable or AWS
Secrets Manager and are never printed. When a query passes its timeout, dbdoc cancels it on the server.

```json
{
  "targets": {
    "trino": {
      "type": "trino", "host": "trino.example.test", "port": 443, "user": "analyst",
      "catalog": "hive", "schema": "sales", "tls": {"mode": "require"},
      "auth": {"type": "env", "var": "TRINO_PASSWORD"}
    },
    "snowflake": {
      "type": "snowflake", "account": "xy12345.us-east-1", "warehouse": "ANALYTICS_WH",
      "role": "ANALYST_RO", "database": "ANALYTICS", "schema": "SALES",
      "auth": {"type": "env", "var": "SNOWFLAKE_TOKEN", "token_type": "programmatic"}
    },
    "bigquery": {
      "type": "bigquery", "project": "example-analytics", "dataset": "sales", "location": "US",
      "maximum_bytes_billed": 10000000000, "auth": {"type": "gcloud"}
    },
    "databricks": {
      "type": "databricks", "host": "workspace.example.test", "warehouse_id": "abcdef1234567890",
      "catalog": "main", "schema": "sales", "auth": {"type": "env", "var": "DATABRICKS_TOKEN"}
    }
  }
}
```

- **Trino / Presto**: Basic auth (password) or `"auth": {..., "scheme": "jwt"}`. Set `"flavor": "presto"` for
  `X-Presto-*` headers. Explain draws the distributed plan.
- **Snowflake**: SQL API v2 with a programmatic access token or OAuth token (`token_type` `programmatic` or `oauth`).
  Statements carry the query tag `dbdoc`. Key-pair JWT sign-in is not supported yet.
  **Browser SSO**: `"user": "jdoe", "auth": {"type": "sso"}` (Snowflake's EXTERNALBROWSER sign-in through your
  identity provider). The first query opens the browser; dbdoc waits on a random `127.0.0.1` port for the sign-in
  to finish. The session (about an hour, renewed with the master token for about four) is cached in
  `~/.dbdoc/snowflake_sso/` so later commands don't open the browser again; set `"cache": false` in `auth` to keep
  it in memory only. SSO targets run statements through Snowflake's session API, not SQL API v2.
- **BigQuery**: the token comes from `gcloud auth print-access-token` (or env / secret). Every query is dry-run first, and
  anything over `maximum_bytes_billed` is refused before it runs.
  `dbdoc estimate bigquery "select ..."` prints how much a query would scan, and the UI shows it while you type.
- **Databricks SQL**: Statement Execution API 2.0 with a personal access token. Set
  `"disposition": "EXTERNAL_LINKS"` for large results (the download links are fetched without your token).
- `dbdoc doctor` checks that each token is present and warns when a BigQuery target has no byte cap.

### More sources: Cassandra, S3 files, Iceberg, ODBC / Oracle

- **cassandra** (Cassandra / ScyllaDB):
  `{"type":"cassandra","host":"db.example","port":9042,"keyspace":"shop","user":"reader","password_env":"CAS_PW","page_size":500}`.
  Read-only (SELECT / DESCRIBE). Username/password sign-in only; Amazon Keyspaces (needs TLS) is not supported yet.
- **s3**: `{"type":"s3","url":"s3://bucket/prefix/","format":"parquet|csv|json","aws_profile":"dev"}`.
  For local folders use `"path"` instead of `"url"`. Optional: `"endpoint"`, `"anonymous": true`, and `"tables"` to
  name groups of files. Queried through DuckDB httpfs; credentials come from the profile and stay in memory.
- **iceberg**: `{"type":"iceberg","path":"C:/warehouse"}` (or `"url": "s3://..."`, or `"catalog_uri"` + `"warehouse"`).
  Table details list snapshots. Time travel: `SELECT * FROM iceberg_scan('<table dir>', snapshot_from_id = N)`.
  Needs DuckDB's iceberg/avro/httpfs extensions (installed on first use unless `"install_extensions": false`).
- **odbc**: `{"type":"odbc","dsn":"MyDsn"}` or `{"type":"odbc","connection_string":"Driver={...};Server=..."}`
  (passwords go in `password_env`, not the string).
- **oracle**: `{"type":"oracle","host":"db.example","port":1521,"service":"ORCLPDB1","user":"reader","password_env":"ORA_PW"}`
  (uses an Oracle ODBC driver). ODBC and Oracle need ODBC support in the Killer runtime; without it they fail
  with the ODBC driver error.

### Host metrics and `dbdoc top`

`dbdoc top <target> [--interval 5] [--once] [--json] [--no-db]` shows a live, htop-style dashboard of the
host (CPU, memory, disks, IO, network) next to key database numbers. Press q or Ctrl+C to quit. The source
is picked per target:

- this computer: SQLite, DuckDB and localhost targets (Windows performance counters, Linux `/proc`, macOS `vm_stat`/`iostat`)
- CloudWatch: RDS, Aurora and DocumentDB (plus RDS Enhanced Monitoring when it is enabled)
- kube: `kubectl top pod` and the pod's limits, for targets reached through kube
- none: other servers show database-side numbers only

Override the choice with `"host_metrics": "local" | "cloudwatch" | "kube" | "none"` on a target. In the UI,
Monitor has a Host section and Home cards show CPU/mem for local targets. Alert rules can use the `host.*`
metric names (`host.cpu_pct`, `host.mem_pct`, `host.disk_pct`, ...).

### Alerts and scheduled jobs (`dbdoc watch`)

Add a `watch` section to your config:

```json
"watch": {
  "interval": "60s",
  "timezone": "local",
  "in_ui": false,
  "notify": {
    "default": ["ops"],
    "channels": {
      "ops":   {"type": "webhook", "url": "env:ALERT_HOOK_URL"},
      "chat":  {"type": "slack", "url": "env:SLACK_HOOK_URL", "min_severity": "critical"},
      "team":  {"type": "teams", "url": "env:TEAMS_HOOK_URL"},
      "local": {"type": "desktop"},
      "log":   {"type": "command", "command": "my-alert-script"},
      "mail":  {"type": "email", "smtp": "mail.example.com:465", "from": "dbdoc@example.com", "to": ["ops@example.com"], "user": "env:SMTP_USER", "password": "env:SMTP_PASS"}
    }
  },
  "rules": [
    {"name": "slow-db",  "kind": "threshold", "target": "prod", "metric": "response_ms", "op": ">", "value": 500, "for": 3, "cooldown": "10m"},
    {"name": "host-cpu", "kind": "threshold", "target": "local", "metric": "host.cpu_pct", "op": ">", "value": 90, "for": "5m"},
    {"name": "conn-odd", "kind": "anomaly", "target": "prod", "metric": "connections", "sensitivity": 3, "warmup": 10, "direction": "up"},
    {"name": "stuck-orders", "kind": "query", "target": "prod", "sql": "select count(*) as n from orders where status = 'stuck'", "column": "n", "op": ">", "value": 0, "severity": "critical", "notify": ["chat"]},
    {"name": "prod-down", "kind": "down", "target": "prod", "after": 3}
  ],
  "jobs": [
    {"name": "open-list", "kind": "query", "target": "prod", "sql": "select id from orders where status = 'open'", "every": "15m"},
    {"name": "nightly-snapshot", "kind": "snapshot", "target": "prod", "cron": "0 3 * * *"},
    {"name": "nightly-backup", "kind": "backup", "target": "prod", "cron": "30 2 * * *"},
    {"name": "weekly-quality", "kind": "quality", "target": "prod", "cron": "0 6 * * 1"},
    {"name": "bench", "kind": "bench", "target": "prod", "sql": "select count(*) from orders", "every": "1d", "enabled": false},
    {"name": "security", "kind": "security", "target": "prod", "every": "1d"}
  ]
}
```

- **Rules** move through ok → pending → firing → resolved. `for` is a number of checks or a duration;
  `cooldown` and `repeat` limit how often a rule notifies again. Anomaly rules learn an EWMA baseline per target
  and metric (kept in `DBDOC_HOME`) and fire when the z-score passes `sensitivity` after `warmup` samples.
- **Notifications** go out on firing and on resolved, with duplicates suppressed. `env:NAME` keeps URLs and
  secrets out of the file. Email supports implicit TLS (port 465) or a plain relay only; STARTTLS is not
  supported, so use a webhook or `command` channel instead.
- **Jobs** use `cron` (5 fields) or `every` (`30s`, `15m`, `1d`). Query job results are saved under
  `DBDOC_HOME/jobs`, with a notification when rows > 0. Backup, quality, bench and security jobs take their
  settings under `"options"` (bench also accepts `sql` / `queries` on the job itself).
- `dbdoc ui --watch` (or `watch.in_ui: true`) runs rules and jobs inside the UI server.

In the UI, the **Alerts** view shows firing and pending alerts and lets you manage rules (enable/disable, edit,
add, test now, anomaly sensitivity). It also has a history timeline, notifier setup with "Send test", and a
Jobs tab (next run, last status, run now). Saving writes the config and keeps a `.bak`.

### Benchmark queries (Perf lab)

`dbdoc bench <target> "<sql>" [-n 100] [-c 4] [--duration 30s] [--warmup 5] [--save name]` runs a read-only
query many times, optionally with several connections at once, and reports latency percentiles and throughput.
- `--baseline name --fail-if-slower 10%` exits 1 on a real slowdown, for CI.
- `--workload file.kore` runs weighted queries with `{{param}}` lists (CSV or list, safely quoted).
- `dbdoc bench compare <a> <b>` gives the % change, a Mann-Whitney p-value, a bootstrap confidence interval and
  a verdict (faster, slower, or no real change). `dbdoc bench list` shows saved runs (in `DBDOC_HOME/bench`).

The UI **Perf lab** tab does the same, with latency histograms, a throughput timeline and A/B compare; the
palette has "Benchmark this query".

### Security center

`dbdoc security <target> [--json]` runs a read-only security scan and gives a 0–100 score and grade (A–F). Each
finding has a severity, evidence and a concrete fix. The scan covers:
- superusers and admins, and logins without expiry;
- any-host (`'%'`) accounts and PUBLIC grants;
- default or test accounts;
- TLS not enforced, and weak auth (md5 vs scram);
- logging and audit turned off;
- idle-in-transaction sessions from unknown apps;
- personal-data columns readable by broad roles;
- file permissions for SQLite and DuckDB;
- your dbdoc config: inline credentials, `"access": "write"` on prod targets, and no `*.local.json` overlay.

`--all` scans every target. The command exits 1 when there are critical or high findings.
`dbdoc access <target> [--user X] [--table T]` shows who can read or write what, as an access matrix, plus the
grant chain (user → role → privilege). `dbdoc audit [--target T] [--since 7d] [--kind write|export|restore] [--grep TEXT]`
shows dbdoc's own activity log as an audit trail, live sessions by user, app and client, and the database's audit setup.

In the UI, the **Security** tab has a score gauge and findings with Copy fix and Open fix in Query (the fix is
shown, never run), an access heat grid (click a cell for its grant chain), sessions by user, and an audit
timeline. Home cards show each target's last grade. Scheduled scans use `dbdoc watch` jobs of kind `security`.

### Data quality

Read-only checks per target. Rules live in the target's `quality` section:

```json
"shop": {"type": "postgres", "...": "...", "quality": {
  "rules": [
    {"check": "not_null", "table": "orders", "column": "customer_id"},
    {"check": "unique", "table": "orders", "columns": ["id", "line_no"]},
    {"check": "accepted_values", "table": "orders", "column": "status", "values": ["new", "paid"], "severity": "warn"},
    {"check": "range", "table": "orders", "column": "amount", "min": 0, "max": 100000},
    {"check": "regex", "table": "customers", "column": "code", "pattern": "^[A-Z]+$"},
    {"check": "like", "table": "customers", "column": "email", "pattern": "%@%.%"},
    {"check": "exists_in", "table": "orders", "column": "customer_id", "ref_table": "customers", "ref_column": "id"},
    {"check": "row_count", "table": "orders", "min": 1000, "max": 5000000},
    {"check": "freshness", "table": "orders", "column": "created_at", "max_age_hours": 24},
    {"check": "custom_sql", "name": "no negative paid orders", "table": "orders", "sql": "select * from orders where status = 'paid' and amount < 0"}
  ],
  "auto": {"tables": ["orders", "customers"]}
}}
```

Severity is `error` (default) or `warn`. Rules on one table share one aggregate scan. Each failure includes up to
5 sample failing rows and the SQL that lists them. Works with PostgreSQL, MySQL, SQLite, DuckDB, SQL Server,
ClickHouse, Trino, Snowflake, BigQuery and Databricks; MongoDB runs the rules as aggregate pipelines.

Automatic checks (no setup; `"auto": false` turns them off): duplicate rows and keys, numeric outliers (Tukey
fences, 3 x IQR), drift against a stored baseline (null %, distinct %, mean/stddev, top values with PSI), null-rate
spikes, and row-count change since the last run.

Freshness uses the database's own clock: SQLite's `now` is UTC, so timestamps stored in local time are off by
the UTC offset.

In the UI, the **Quality** tab has health cards per table, results with pass/warn/fail chips and trend sparklines,
failure details with sample rows and "Open SQL in Query", drift bars (baseline vs now), and a rule editor with
one-click Accept of suggestions (saves the config, keeps a `.bak`). Expanded sidebar tables get a **Quality**
link. Baselines and run history are stored in `$DBDOC_HOME/quality/<target>/`.

### Backup, restore and import

Backups go to `~/.dbdoc/backups/<target>/<time>/` (or `$DBDOC_HOME/backups`) with a `manifest.kore` listing
tables, row counts, sizes and SHA-256 hashes. The source is never written to.

| Database | How it is backed up |
|---|---|
| SQLite | `VACUUM INTO` |
| DuckDB | `EXPORT DATABASE` (Parquet) or a file copy |
| PostgreSQL / MySQL | `pg_dump` / `mysqldump` when installed (password passed through the environment or a temporary file, never on the command line), otherwise a built-in logical dump in a read-only transaction |
| MongoDB | collections as JSON lines |

Restore and import only go to targets with `"access": "write"`:
- Restore shows a plan first. SQLite and DuckDB restores write a new file next to the target unless you pass
  `--replace`; replacing, or restoring into production, needs the target name typed to confirm.
- Import infers column types and runs in one transaction with batched inserts; a bad row rolls everything back.
  `--dry-run` inserts every row and then rolls back.

In the UI: **Tools → Backup & restore** (run with progress; list with verify, restore and delete; retention) and
**Tools → Import data** (drag and drop up to 20 MB, editable inferred schema, dry run).

### Saved queries

Team queries live in `dbdoc.queries.kore` next to the config (commit it); personal ones stay in the browser or
`dbdoc.queries.local.kore`. Queries have a folder, tags, a description, a target type and `{{name}}` parameters.
In the UI: Tools -> Saved queries (Team / Mine tabs, search, copy/move), and Ctrl+K "Team query: ...".
The `.kore` file is binary, so git cannot merge concurrent edits to it.

## Install

1. Install the Killer runtime and put `killer` on your PATH, or set `KILLER` to the binary's path
   (the launchers look at `$KILLER`, then next to the launcher, then PATH).
2. Install dbdoc without admin rights:
   `powershell -ExecutionPolicy Bypass -File install.ps1 [-Dir D] [-NoPath] [-Uninstall]` on Windows, or
   `sh install.sh [--no-path] [--uninstall]` on macOS/Linux. You can also clone this repository and add it to
   your PATH (`dbdoc.cmd` on Windows, `dbdoc` on macOS/Linux after `chmod +x dbdoc`).
3. Install the tools your targets need: the AWS CLI v2 (for Athena, Secrets Manager, IAM and EKS)
   and `kubectl` (for tunnels).

Updates: `dbdoc version --check`, `dbdoc update [--yes]` and `dbdoc update --rollback`. The feed comes from
`--url`, `$DBDOC_UPDATE_URL`, or config `"update": {"url": "https://api.github.com/repos/<org>/dbdoc/releases/latest"}`
(GitHub releases format, a `latest.json`, or a local folder). Downloads are SHA256-verified, the previous
version is kept for rollback, and nothing updates without asking.

## Configure

Copy [examples/dbdoc.example.json](examples/dbdoc.example.json) to `./dbdoc.json` or
`~/.dbdoc/config.json` and edit it. dbdoc looks for its config in this order:

1. `--config FILE`
2. `$DBDOC_CONFIG`
3. `./dbdoc.json`
4. `~/.dbdoc/config.json`

The matching `*.local.json` file is merged on top.

| Key | Meaning |
| --- | --- |
| `aws.profile`, `aws.region` | Defaults for every AWS call; a target or kube entry can set `aws_profile` / `aws_region` |
| `kube.<name>` | `kubeconfig`, `context`, `namespace`, `aws_profile` (passed as `AWS_PROFILE` for EKS logins) |
| `targets.<name>.type` | `postgres`, `mysql`, `sqlite`, `duckdb`, `redis`, `athena`, `mongodb`, `dynamodb`, `elasticsearch`, `opensearch`, `clickhouse`, `sqlserver`, `trino`, `presto`, `snowflake`, `bigquery`, `databricks`, `cassandra`, `s3`, `iceberg`, `odbc`, `oracle` or `kore` |
| `host`, `port` | The real server (default port per type). When tunnelling, `host` is the name checked on the TLS certificate |
| `via` | `{ "kube", "resource" (svc/x or pod/x), "remote_port" }` to go through `kubectl port-forward` |
| `local_port` | Local end of the tunnel (default: `remote_port`) |
| `database`, `user` | Login database and user (Redis: `database` is the number, 0-15) |
| `path` | SQLite / DuckDB: the database file, opened read-only (read-write only for `exec` / Write mode on a write target) |
| `access` | `"read"` (default) or `"write"` to allow `dbdoc exec` and UI Write mode. Not for Athena or KORE |
| `writer_host` | Writer endpoint of a cluster (set by Discover). Used instead of `host` when `access` is `"write"` |
| `views` | DuckDB without `path`: `{"sales": "~/data/sales/*.parquet", "users": "~/data/users.csv"}` makes in-memory views over files |
| `tables` | KORE: `{"orders": "~/data/orders.kore"}` names the `.kore` files you can query (or `path` for one file) |
| `auth` | `{"type":"none"}`, `{"type":"env","var":"PGPASSWORD"}`, `{"type":"secret","secret_id":"...","user_key":"username","password_key":"password"}`, `{"type":"iam_rds"}`, `{"type":"aws_sigv4","service":"es"}` (OpenSearch / Elasticsearch on AWS; `aoss` for Serverless) |
| `tls` | `{ "mode": "disable" \| "prefer" \| "require", "ca_file": "~/certs/bundle.pem", "server_name": "..." }` (SQL Server also `"trust_server_certificate": true`) |
| `prod` | `true` marks a production target in `targets` and `connect` output |
| `workgroup`, `catalog`, `output` | Athena settings (`output` is an `s3://` results location) |
| `tools.dbeaver`, `tools.compass` | Paths to the desktop apps if they are not on PATH |
| `tools.sqlcmd` | Path to `sqlcmd` (SQL Server targets) if it is not on PATH |
| `ai.provider` | AI assistant: `killer` (built in, local), `ollama` (local), `openai`, `azure` or `anthropic`. Without it, nothing is sent anywhere |
| `ai.model`, `ai.url` | Model name and API base URL (defaults per provider, e.g. Ollama at `http://localhost:11434`). For `killer`, a `.gguf` path or a file name in `~/.killer/models` |
| `ai.api_key` | Never the key itself: `{"type":"env","var":"OPENAI_API_KEY"}` or `{"type":"secret","secret_id":"..."}` |
| `ai.send_samples` | `true` also sends 3 sample rows per table (default `false`: schema and row counts only) |

A local, private assistant with nothing else to install:
`"ai": {"provider": "killer", "model": "qwen2.5-coder-1.5b-instruct-q4_k_m.gguf"}`. Killer's own inference engine
runs the model inside dbdoc (llama, mistral and qwen2 GGUF models). Or use Ollama:
`"ai": {"provider": "ollama", "model": "llama3.1"}`.

## Use

```text
dbdoc init                            find AWS profiles + kube contexts, write a starter config
dbdoc init --scan --profile a,b       also find RDS/Aurora, DocumentDB, DynamoDB, OpenSearch in those accounts
dbdoc init --scan --context my-eks    also find database services in that kube context
dbdoc init ... --dry-run              print the merged config, write nothing (existing entries are never changed; a .bak is kept)
dbdoc targets                         list targets
dbdoc doctor                          check everything, with a fix for each problem
dbdoc connect orders-dev              tunnel + login test + connection details
dbdoc connect orders-dev --gui        ...then open DBeaver
dbdoc query orders-dev "select 1"     one read-only query (--json, --csv, --max-rows N, --file q.sql)
dbdoc query lake "show tables"        Athena through the AWS CLI
dbdoc query cache HGETALL user:42     Redis read commands (GET, HGETALL, LRANGE, SCAN, INFO, ...)
dbdoc query docs 'db.orders.find({status: "open"}).limit(20)'   MongoDB / DocumentDB
dbdoc query dyn "SELECT * FROM \"orders\" WHERE \"pk\" = 'a1'"           DynamoDB (PartiQL)
dbdoc query search --file q.txt         Elasticsearch / OpenSearch (GET idx/_search + JSON body, or SQL)
dbdoc query events "select kind, count() from analytics.events group by kind"   ClickHouse (HTTP)
dbdoc query shop "select top 20 * from dbo.orders"   SQL Server (through sqlcmd)
dbdoc query shop "exec sp_help 'dbo.orders'"         SQL Server read-only system procedures
dbdoc query files "select region, sum(amount) from sales group by 1"   DuckDB over Parquet/CSV
dbdoc query orders-dev "select * from orders" --max-rows 100000 --out orders.kore
dbdoc exec orders-dev "update orders set status = 'shipped' where id = 7"   preview only: runs and rolls back
dbdoc exec orders-dev --file fix.sql --commit                           apply the change for real
dbdoc exec orders-dev "delete from orders" --commit --confirm orders-dev   dangerous changes need the target name
dbdoc exec cache "SET feature:x on" --commit                           Redis, MongoDB, DynamoDB, OpenSearch: no rollback, so commit runs it
dbdoc tunnel list | stop <target> | stop --all
dbdoc snapshot orders-dev             save the schema; dbdoc snapshots orders-dev lists them with changes
dbdoc diff orders-dev orders-prod --sql   schema differences + migration SQL (a target or a snapshot file each side)
dbdoc ask orders-dev "top 10 customers by orders this year" [--execute]
dbdoc fed "select c.name, count(*) from @crm.customers c join @shop.orders o on o.customer_id = c.id group by 1"
dbdoc blast orders-dev "delete from customers where id = 7" --out rollback.sql
dbdoc indexlab orders-dev "select * from orders where status = 'open'" --measure [--allow-local-index] [--analyze]
dbdoc diagnose orders-dev --cloudwatch 60
dbdoc pii orders-dev
dbdoc replay orders-new --from orders-dev --days 7
dbdoc estimate bigquery "select ..."  bytes a BigQuery query would scan (dry run)
dbdoc watch [--once]                  run alert rules and scheduled jobs (or a single cycle)
dbdoc alerts list | test <rule> | history | check
dbdoc jobs list | run <job>
dbdoc bench <target> "<sql>" [-n 100] [-c 4] [--save name] [--baseline name --fail-if-slower 10%]
dbdoc bench compare <a> <b> | list
dbdoc security <target> [--json] [--all]   security score, findings and fixes (exit 1 on critical/high)
dbdoc access <target> [--user X] [--table T]
dbdoc audit [--target T] [--since 7d] [--kind write|export|restore] [--grep TEXT]
dbdoc quality <target> [--table T] [--json] [--no-auto]   data quality checks (exit 1 when an error check fails)
dbdoc quality suggest <target> <table> | baseline <target> <table> | history <target> [--limit N]
dbdoc backup <target> [--tables a,b] [--exclude c] [--compress] [--keep N] [--days D] [--out DIR]
dbdoc backups [target] [--json]       list backups; also backups rm <backup>, backups prune <target> --keep N|--days D
dbdoc verify <backup>                 manifest, SHA-256, row counts, SQLite integrity_check
dbdoc restore <backup> --to <target> [--replace] [--yes]
dbdoc import <file> --to <target> --table <name> [--create|--append] [--dry-run] [--format csv|tsv|json|jsonl|parquet|kore]
dbdoc top orders-dev [--once] [--json] [--no-db]   live host + database dashboard
dbdoc saved list | run <name> [target] --param status=open | add <name> "<sql>" [--folder F --tags a,b --mine] | rm <name>
dbdoc version [--check]               version, and whether an update is available
dbdoc update [--yes] | --rollback     install the latest release (asks first) or go back
dbdoc ui [--port N] [--no-open]       local web page (127.0.0.1 only)
dbdoc config path | check | show
```

Read a saved `.kore` result from any Killer script:

```killer
rows = kore2_read("orders.kore")          # [[1, "shipped", 20.5], [2, nil, nil], ...]
cols = kore2_schema("orders.kore")        # [{"name": "id", "type": "int"}, ...]
```

Exit codes: `0` for success, `1` when `doctor` or `config check` finds problems, `2` for errors.

`DBDOC_HOME` moves the state directory, which defaults to `~/.dbdoc` and holds `tunnels.json`,
`logs/` and `activity/`. The activity log is one tab-separated file per day (UTC); finished days
are compacted into `.kore` files and days older than 30 are deleted. It stores the query text
and error messages, but never passwords or result rows.

AWS secrets and RDS IAM tokens are cached in memory for 10 minutes, so repeated queries and live
monitoring skip the AWS CLI call. A login failure clears the cache and fetches the secret again.

## Security notes

- Targets are read-only unless the config says `"access": "write"`; no command-line flag can
  turn writes on. For read-only targets, still give dbdoc a read-only database user: the guard is a
  safety net, not a permission system. For write targets, the database user's grants are the real
  limit, and every change is previewed first, needs a typed confirmation when it is dangerous, and
  is recorded in the activity log.
- Secrets live only in memory. DBeaver and Compass are started without the password, and they ask
  for it.
- Tunnels listen on `127.0.0.1` only.
- `dbdoc ui` listens on `127.0.0.1` only and makes a new random token each time it starts.
  The page needs the printed link, and every API call needs the token. Requests with another
  `Host` header are refused, which stops DNS rebinding. It uses the same guards as the CLI. A
  `prod` target also needs the "I know this is production" box ticked, for reads and for writes. Saved
  files go to `~/Downloads`.

## Development

```text
cd tests
killer test
```

The web UI is written in Killer too (`ui_app/`, entry `ui_app/main.killer`). `dbdoc ui` compiles it
to one JavaScript page at startup with Killer's `js_compile_file`; set `DBDOC_UI_DEV=1` to
recompile on every page load while you edit it. To see the generated page,
run `killer js ui_app/main.killer --html -o page.html`.

A prebuilt page speeds up startup: `killer run tools\release.killer ui` writes `ui_app\page.html` and
`page.hash`, and `dbdoc ui` uses it while the sources hash matches (`DBDOC_UI_DEV=1` always compiles).

Browser end-to-end tests: `node tests\ui_e2e\run.js --killer <path-to-killer>` (Node 22+, Edge or Chrome, no npm
packages; options `--browser`, `--headed`, `--keep`, `--only`, `--port`).

Releases: `killer run tools\release.killer [--out D] [--killer EXE] [--platforms ...]` builds
`dist\dbdoc-<ver>-windows-x64.zip`, the Linux/macOS `.tar.gz` files, `SHA256SUMS` and `latest.json`. The version
lives in `DBDOC_VERSION` in `lib\util.killer`.

## Roadmap

- Snowflake key-pair (JWT) sign-in, which needs RSA signing in Killer
- Amazon Keyspaces (Cassandra over TLS)
- Oracle / ODBC, which needs ODBC support in the Killer runtime

## License

MIT. See [LICENSE](LICENSE).
