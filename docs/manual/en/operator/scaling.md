<!-- source-sha256: 2a5289bbc2666053950f3879979c2aa9ec0fc15b90f22d6e762e8d812d7dd453 -->
# Running several processes

One instance (one DB) can run as several CMS processes. If one process stops, the remaining ones keep the delivery API and the admin API available.

## What must be the same

Use the same of each of these for every process.

- **Configuration file**: The same contents (including the secrets).
- **Encryption key**: The same file. When you rotate the key, restart every process with the new key.
- **DB**: Connect to the same PostgreSQL.
- **Media storage**: Every process must be able to read the same files. On one host, they can share a local directory. Across several hosts, use S3-compatible storage ([Configuration file](config.md#s3-compatible-storage-medias3)).
- **CMS version**: When updating, stop every process before starting the new version (never run the old and new versions at the same time. See [Updating](update.md)). The DB migration runs at every startup, but a DB lock lets only one run at a time, so you can start the processes together.

## Two processes with the official Compose

Adding `deploy/docker-compose.two.yml` starts a second CMS (`yomi2`). It uses the same configuration, key, media storage (`./data/yomi`) and DB as the first.

```bash
docker compose -f docker-compose.yml -f docker-compose.two.yml up -d
```

- `yomi2` listens only on `127.0.0.1:8081` on the host (the first listens on `127.0.0.1:8080`).
- Neither the PostgreSQL port nor the metrics port is opened.
- If you have a `docker-compose.override.yml` to use the released image, it is not read automatically when you list files with `-f`. Add `-f docker-compose.override.yml` too, and write the same `build: !reset null` and `image:` for `yomi2`.

Check that they have started.

```bash
curl http://127.0.0.1:8080/healthz
curl http://127.0.0.1:8081/healthz
```

## Load balancing with a reverse proxy

With Caddy, it looks like this. It does not send requests to a process that does not answer `/healthz`, and waits a little while choosing another one.

```
yomi.example.com {
    reverse_proxy 127.0.0.1:8080 127.0.0.1:8081 {
        lb_policy round_robin
        health_uri /healthz
        health_interval 5s
        lb_try_duration 5s
    }
}
```

- Requests are handled in the same way whichever process receives them, so you do not need to keep sending the same person to the same process (sticky sessions).
- Set `trusted_proxies` as with one process ([Installation](install.md#3-set-up-a-reverse-proxy)). The configuration file is shared, so change it in one place and restart both.
- With nginx, leave `proxy_buffering` at its default, `on`, as with one process ([Installation](install.md#3-set-up-a-reverse-proxy)).

## What is coordinated across processes

| Item | How it works |
|---|---|
| Rate limits | The total of all processes is counted in the DB. If the DB cannot be reached, requests are refused with 503 rather than let through uncounted |
| Jobs (webhooks, email, recalculation and so on) | The workers of any process can run them. A running job stays reserved for as long as it runs, so other processes do not start the same job even if it is slow (runs can overlap briefly if a process is paused or loses its database connection). A job that runs for more than one hour is stopped and tried again. Across all processes, at most two jobs run at the same time for one workspace, and at most three for one organization when two or more organizations have workspaces |
| Periodic tasks (deleting old records, exporting the audit log, detecting sudden increases, scheduling the batch calculation of related entries, link and source checks) | Only one process does each round |
| Real-time updates in the admin UI | They go through the DB and reach people connected to any process |

## What is counted per process

The following limits are per process. The limit for the whole instance grows with the number of processes.

- The number of requests processed at the same time (`limits.max_concurrent_requests`), the number of queries run at the same time, and the numbers of media files served (in total and per source) and images converted at the same time. When two or more organizations have workspaces, one organization can serve at most three quarters of the total number of media files.
- The number of publishes, schedulings, publish checks and imports running at the same time: at most four in total, and at most three for one organization when two or more organizations have workspaces. Imports are limited to one per organization.
- The number of functions running at the same time. Hooks before saving and publishing, URL functions, body conversion and deployment checks together: at most the number of CPUs (at least two). Hooks after saving and publishing are counted separately: at most half of that. When two or more organizations have workspaces, one organization can use at most three quarters of each (at least one).
- **DB connections**: One process uses up to 17 (16 for normal processing, 1 for migrations and creating roles). Check that `max_connections` in PostgreSQL (100 in the official image) is greater than `number of processes × 17` plus other connections such as backups.

## When a process stops

- When a process is stopped normally (`SIGTERM`), for example for an update, it waits up to five seconds for its running jobs to finish, then stops the rest and returns them to the queue. Do not set the time between the signal and a forced stop to less than 10 seconds (the Docker default). The remaining processes (or the next one to start) run them again right away.
- Jobs that a crashed or force-stopped process was running are run again by the remaining processes after `lock_seconds` in `[jobs]` (300 seconds by default) has passed ([Configuration file](config.md#jobs-jobs)).
- If processes keep stopping while running the same job (normal stops count too), it is given up after a number of attempts that depends on the kind of job, and recorded as failed.
- **If a process stops between sending a webhook and recording the result (including while it waits for the response), the same event may be sent again.** On the receiving side, remove duplicates by the event ID (which is covered by the signature).

## Metrics

If you use metrics, collect them from each process. For which values to add up and which to take from only one process, see [Monitoring and audit logs](monitoring.md#metrics).
