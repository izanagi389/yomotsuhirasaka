<!-- source-sha256: d8d3013ea485540bf622fe0222ca65cd4ef65d8b3fbe648bb20bf4187a53424a -->
# Monitoring and audit logs

## What to watch

| What | Where |
|---|---|
| Whether the server is running | `GET /healthz` (returns `ok`) |
| Server logs | Standard error (`docker compose logs yomi`). Passwords, tokens, API keys, cookies, entry bodies and questions are never written there |
| Free disk space | The media storage and the PostgreSQL volume |
| Whether backups succeed | [Backup and recovery](backup.md) |
| Notifications to administrators | "Server administration" → "Notifications", and the exports described below |
| Numbers of requests, jobs, budgets and so on | Metrics ("Metrics" below) |

## Metrics

If you write an administrative port in `listen` under `[metrics]` in the configuration file, `GET /metrics` on that port returns metrics in the Prometheus format. They are not returned from the port of the delivery API and the admin API (the general `listen`).

```toml
[metrics]
listen = "127.0.0.1:9464"
```

- There is no authentication. Do not expose the port, and make it reachable only from Prometheus. The official Docker Compose does not open it.
- Entry bodies, questions, secrets, email addresses and URL paths are not included.

| Name | Description |
|---|---|
| `yomi_http_requests_total` | Number of requests (`api`: `delivery`, `answer`, `admin`, `media`, `other`; `status`: `2xx` and so on) |
| `yomi_http_request_duration_seconds` | Time until the response headers are returned (`api`) |
| `yomi_rate_limited_requests_total` | Number of requests refused by rate limits (`api`) |
| `yomi_egress_failures_total` | Failures of outbound traffic (`reason`: `timeout`, `connect_failed` and so on) |
| `yomi_image_transform_refusals_total` | Number of image conversions refused because the server was busy |
| `yomi_jobs_pending` | Number of unfinished jobs (`kind`, `workspace_id`) |
| `yomi_jobs_failed` | Number of jobs that are no longer retried (`kind`) |
| `yomi_budget_used_tokens` | Number of tokens used this month (UTC) (`workspace_id`, `kind`, `direction`) |
| `yomi_db_pool_connections` | Number of DB connections of this process (`state`: `idle`, `in_use`) |

If you run several processes, collect from each process. Names that end in `_total` and `yomi_db_pool_connections` are values per process, so add them up. `yomi_jobs_*` and `yomi_budget_used_tokens` are values for the whole instance, so do not add them up. Take them from only one process.

## Notifications to administrators

The following get a "notify" mark in the audit log, and appear in the export destinations and the admin UI.

- A sudden increase in failed logins or in requests that hit rate limits
- Multi-factor authentication resets, creation of a server administrator, emergency commands, an audit log export destination that has stopped, and so on

Those for the instance appear under "Server administration" → "Notifications" for the last 7 days. Those for a workspace appear in "To do" for that workspace's admins, and those for an organization appear both under "Organization settings" → "Notifications" and under "Server administration" → "Notifications". "Mark as read" only removes an item from your own list. The record stays in the audit log.

A notification about a sudden increase includes the IP addresses, user IDs and email addresses (only those of existing accounts) with the highest counts. The one for organization administrators includes only the members of that organization, and no IP addresses.

The thresholds for a sudden increase are set in `[alerts]`.

| Item | Default | Description |
|---|---|---|
| `login_failures` | 30 | Number of failed logins |
| `rate_limited` | 100 | Number of requests that hit a rate limit (429) |
| `window_seconds` | 300 | The period over which they are counted |
| `cooldown_seconds` | 1800 | Interval between notifications of the same kind |

Each must be an integer of 1 or more. The server does not start with 0 or less (a period of 0 or less would silently stop the notifications, and a threshold or interval of 0 or less would send one every time).

## Notifications to users

If SMTP is set up, users are told by email about a login from a new device or country, changes to their password or multi-factor authentication, and the issuing of API keys and personal tokens. Detecting the country needs [`geoip_database`](config.md#login-history-login_history).

## Audit log

Sensitive operations are recorded (logins, permission changes, issuing and revoking keys, changes to LLM settings and budgets, viewing the question log, deploys, corrections, erasures and so on).

- Entry bodies and questions are not included, only IDs and the kind of operation.
- It is append-only. Even administrators cannot edit or delete it from the admin UI or the admin API. DB privileges protect it as well.
- The instance's log is under "Server administration" → "Audit log", and only server administrators can see it. A workspace's log can be seen by that workspace's admins. Organization administrators can see operations on the organization and the logs of all its workspaces under "Organization settings" → "Audit log".
- When an administrator asks for a reset for someone out of scope, it is not issued. The logs of the workspace and the organization get the same "reset accepted" record as for an issued reset. The instance's log shows that it was not issued, as `reset.declined_outside_scope`. Its targets are the IDs of the person and of the workspace or organization where the operation was done.

The retention period is set with `[audit] retention_days` (365 days by default, at least 30, one value for the instance). Older records are deleted automatically. However, records that have not been fully sent to the export destinations are kept.

## Exporting the audit log

You can export all records. **We recommend exporting them, so that they remain in a place where they cannot be deleted even if an administrator's account is taken over.** The CMS's automatic deletion does not cover what has been exported, so storing it is the operator's responsibility.

```toml
[audit_export]
stdout = true                            # Write to standard output (server logs go to standard error, so they do not mix)
file = "/data/audit.jsonl"               # File to append to

[[audit_export.webhooks]]
url = "https://logs.example.com/yomi"
secret_file = "/data/audit-webhook.secret"   # File with the signing secret
```

The format is JSON, one record per line.

```json
{"type":"audit","id":"…","at":"2026-11-08T12:00:00.000000Z","workspaceId":"…","organizationId":"…","actorUserId":"…","action":"entry.published","targetIds":["…"],"notify":false}
```

- Records are sent in order, in batches of up to 100. Failed batches are retried. If the secret file of a destination in the config file cannot be read, that also counts as a failed batch.
- The same record can arrive twice, for example when the server stops suddenly. Use the record's `id` to tell duplicates apart.
- Destinations in the config file do not wait for workspace and organization destinations. Workspace and organization destinations are sent to in parallel, at most 8 at the same time. When two or more organizations have workspaces, one organization can use at most 6 of them. If some of these destinations respond slowly, records can reach the other workspace and organization destinations about a minute and a half late.
- Records are sent in order, and not losing any of them takes priority over speed. If a record has not been committed yet, later records wait for it. If the wait is longer than 1 minute, the server log shows the warning `audit export: waiting for a transaction`. The following command shows the connections that others are waiting for.

  ```bash
  docker compose exec db psql -U postgres -c "SELECT a.pid, a.usename, a.client_addr, a.state, a.xact_start FROM pg_locks l JOIN pg_stat_activity a USING (pid) WHERE l.locktype = 'advisory' AND l.classid = 2037345641 AND l.objsubid = 2 ORDER BY a.xact_start"
  ```

  If the connection belongs to a server that is stuck, close it with `SELECT pg_terminate_backend(<pid>)`. The operation that connection was performing is rolled back.
- If sending keeps failing for 7 days, the destination becomes "Stopped", and nothing is sent until you resume it. The stop appears in the server log (error) and in the notifications to administrators. Records that passed the retention period and were deleted while it was stopped cannot be sent.
- For the export destinations of workspaces and organizations, an administrator can continue from where it stopped with "Resume" on the screen.
- For the export destinations in the configuration file, fix the destination and then continue from where it stopped with the following command. No restart is needed.

  ```bash
  docker compose exec yomi yomi-server resume-audit-export --config /data/config.toml
  ```
- An export destination removed from the configuration file is stopped at the next startup, and server administrators are notified. Records past the retention period are deleted without waiting for a stopped destination. If you put the same destination back in the configuration, sending continues from where it stopped at the next startup.
- If you run several servers, use the same `[audit_export]` on all of them. When a server with a different configuration starts, it also stops the destinations that the other servers use.
- The webhook signature has [the same format as entry webhooks](../developer/webhooks.md#audit-log-export-destinations).

Workspace admins can also create export destinations for the records of their own workspace, with "Export destinations" at the top right of "Administration" → "Audit log". Organization administrators can create export destinations that receive the records of the organization and its workspaces together, under "Organization settings" → "Audit log" (up to 5 per organization).

## Login history

Users can see their own under "Account" → "Sessions and history". It is deleted automatically after 90 days ([`[login_history]`](config.md#login-history-login_history)).
