<!-- source-sha256: 2233c496f9cd92a716b73f9e9ff5961de9163cf230d54b7b01af96f61d12150c -->
# Configuration file

This is the TOML file that `yomi-server init` creates (`./data/yomi/config.toml` with the official Docker Compose). The server does not start if the file has an unknown item. Restart the server after changing it.

Relative paths are relative to the directory that contains the configuration file. This does not apply to `login_history.geoip_database`, `audit_export.file` and `secret_file` in `audit_export.webhooks`, so write those as absolute paths.

**This file contains secrets such as the DB passwords.** Make sure that other people cannot read it.

## General

| Item | Default | Description |
|---|---|---|
| `production` | Required | Whether this is a production configuration. In production, the server does not start if any of the startup checks fails |
| `dev_mode` | `false` | Development mode (accepts arbitrary queries). It cannot be enabled in production |
| `public_url` | Required | The public URL. `https://` in production. Links for resets and invitations are built only from this |
| `listen` | Required | The address to listen on |
| `log_level` | `info` | How detailed the logs are (`error`, `warn`, `info`, `debug`, `trace`) |
| `encryption_key_file` | | The encryption key file |
| `trusted_proxies` | `[]` | IP addresses of proxies whose `X-Forwarded-For` is trusted. Values from anywhere else are ignored |
| `default_locale` | `en` | The default language of the instance (`ja`, `en`). Used for email to users who have not set a language |

### Startup checks

With a production configuration, the server shows the reason and stops if any of these is true.

- A secret (a DB or SMTP password, the OIDC client secret, the S3 secret access key, or the signing secret of an audit log export destination) is empty, shorter than 16 characters, a known default value, or one character repeated
- The user for the DB connection is a superuser
- The user in `[database]` has `CREATEROLE`, or the user in `[migration_database]` does not have it
- `dev_mode` is enabled
- `public_url` is not https
- An LLM endpoint, a webhook for audit log export, or the S3-compatible storage for media (`media.s3.endpoint`) is not https (except for destinations listed in `egress.internal_destination_exceptions`)
- Unencrypted SMTP is set for a destination other than loopback
- The URL of a DB other than loopback has no `sslmode` (or has `prefer` or `allow`)

Errors such as these stop the server even outside production: there is no encryption key, PostgreSQL is older than 16, a connection URL contains a password, a value in `media.transform_widths` is out of range, the endpoint or bucket name in `[media.s3]` is malformed, or a file named in the configuration (the S3 secret access key, the signing secret of an audit log export destination, `geoip_database` and so on) cannot be read.

## Database (`[database]`, `[migration_database]`)

| Item | Description |
|---|---|
| `url` | The connection URL. **Do not include the password** |
| `password` | The password |

`[database]` is for normal processing (it cannot run DDL). `[migration_database]` is for migrations and for creating workspace roles, and has `CREATEROLE` and DDL privileges. Neither can be a superuser.

If the DB is not on the same host, write `sslmode` in the URL.

- `sslmode=verify-full` (recommended): encrypts, and verifies the certificate and the host name.
- `sslmode=require`: encrypts, but does not verify the certificate.
- `sslmode=disable`: does not encrypt. Use it only on a trusted closed network, such as within one Docker network. The official Docker Compose uses this.

If you leave it out, it becomes `prefer`, which silently connects without encryption when TLS is not available. For this reason, a production configuration refuses to start.

## Sessions (`[session]`)

| Item | Default | Description |
|---|---|---|
| `absolute_lifetime_seconds` | 43200 (12 hours) | The longest time since login |
| `idle_timeout_seconds` | 7200 (2 hours) | How long a session can be idle |
| `reauth_window_seconds` | 600 (10 minutes) | How long a reauthentication stays valid |
| `one_time_token_lifetime_seconds` | 1800 (30 minutes) | How long reset and invitation links are valid |

## Rate limits (`[limits]`)

| Item | Default | Meaning |
|---|---|---|
| `account_mails_per_organization_per_hour` | 100 | Invitation and reset emails that administrators can send per hour in one organization (counted together). In an organization with two or more workspaces, one workspace can use up to three quarters of this. Operations by server administrators and password resets that people request themselves are not counted |
| `invalid_api_keys_per_ip_per_minute` | 600 | Limit on invalid delivery API keys from one source address |
| `request_timeout_seconds` | 120 | Time to process a request (including reading its body). For deploys, imports and template switches, only the time to receive the body counts. For a large import over a slow connection, split it or raise this value. Beyond this, the answer is `request_timeout` (503) |
| `max_concurrent_requests` | 2048 | Number of requests processed at the same time. Beyond this, the answer is `server_busy` (503). The same code is returned when too many publishes, schedulings, publish checks or imports are running |


| Item | Default | Description |
|---|---|---|
| `login_attempts_per_ip_per_minute` | 30 | Login attempts per minute from one IP address (a /64 for IPv6) |
| `admin_requests_per_user_per_minute` | 600 | Admin API requests per minute for one user. Requests with personal tokens are counted together |
| `admin_requests_per_workspace_per_minute` | 3000 | Admin API requests per minute for one workspace. Only requests from its members are counted |
| `max_entries_per_workspace` | 100000 | Number of entries in one workspace. Each translation counts as a separate entry, and entries waiting for physical deletion are included |
| `max_versions_per_entry` | 1000 | Number of versions of one entry. Each publication adds one. Old versions are not deleted, so the entry can no longer be published once the limit is reached |
| `max_versions_per_workspace` | 500000 | Number of versions in one workspace |
| `max_queries_per_workspace` | 1000 | Number of registered queries in one workspace |
| `query_registrations_per_workspace_per_minute` | 60 | New query registrations per minute for one workspace. Registering text that is already registered is not counted |

## Authentication (`[auth]`)

| Item | Default | Description |
|---|---|---|
| `mfa_required_for_everyone` | `true` | Require multi-factor authentication for everyone |

### Checking for breached passwords (`[auth.breached_passwords]`)

This is off by default. **We recommend turning it on.** Only the first 5 characters of the password's SHA-1 are sent. If the service cannot be reached, setting a password is not blocked, and only the length and pattern checks apply.

```toml
[auth.breached_passwords]
base_url = "https://api.pwnedpasswords.com"
timeout_seconds = 3
```

### SSO (`[auth.oidc]`)

```toml
[auth.oidc]
issuer = "https://idp.example.com"
client_id = "…"
client_secret = "…"
display_name = "Company SSO"      # Name of the button on the login screen. The default is SSO
jit_domains = []                  # Invitation only if empty (default)
```

- Register `<public_url>/api/admin/session/oidc/callback` as the redirect URL at the IdP.
- If you set `jit_domains`, an account is created at first login for people whose ID token has a true `email_verified` and a matching domain.
- An existing account is never linked just because the email address is the same. Linking happens when an invitation is accepted, or when the user does it while logged in.
- Server administrators, and organization and workspace administrators, need to register a passkey in the CMS even with SSO.
- What you set here is the provider for the whole server. When an account is created automatically, the person joins the default organization. The IdP of each [organization](organizations.md) is set by its administrators in the admin UI (not in the configuration file).
- **To connect to an in-house IdP, add its host to `[egress] internal_destination_exceptions`.** For an organization's IdP, add it to `workspace_internal_destination_exceptions`. Fetching the OIDC configuration also goes through the shared outbound HTTP layer, so it cannot reach internal addresses otherwise.

## Email (`[smtp]`)

```toml
[smtp]
host = "smtp.example.com"
port = 587                 # Optional (587 for starttls, 465 for tls)
security = "starttls"      # starttls (default), tls, none
username = "…"
password = "…"
from = "CMS <yomi@example.com>"
```

`none` can be used only for a relay on the same host (a loopback destination).

Without SMTP, the following applies.

- Notifications to users (a login from a new device, a password change and so on) are not sent.
- Reset and invitation links are shown once, on the screen of the person who issued them.
- Only server administrators can issue invitations and resets (because whoever receives the link can impersonate the person it is for).
- The "Forgot your password?" email does not arrive.

## Login history (`[login_history]`)

| Item | Default | Description |
|---|---|---|
| `retention_seconds` | 7776000 (90 days) | Retention period |
| `sweep_interval_seconds` | 3600 | Interval between deletions |
| `geoip_database` | None | Data for looking up the country (MaxMind DB format). The country is kept in the history, and users are told about a change of country, only when this is set. The data is not bundled |

## Media (`[media]`)

| Item | Default | Description |
|---|---|---|
| `root` | Required | The directory for local storage. Not used when `[media.s3]` is set (the item is still required) |
| `public_base_url` | `/media` under `public_url` | The start of the URLs used for delivery |
| `max_pixels` | 50000000 | Limit on the number of pixels in one image |
| `max_file_bytes` | 20971520 (20 MB) | Limit on the size of one file |
| `default_workspace_quota_bytes` | 5368709120 (5 GB) | Limit on the media size of a workspace |
| `processing_timeout_seconds` | 20 | Limit on the time to process an image |
| `max_concurrent_serves` | 512 | Limit on the number of files served at the same time. Requests beyond it get 503 (with `Retry-After`). When two or more organizations have workspaces, one organization can use at most three quarters of it |
| `max_concurrent_serves_per_ip` | 64 | Limit on the number of files served at the same time to one source IP address (a /64 for IPv6). Beyond it, the answer is 429 (with `Retry-After`). 0 turns counting off. Keep it well below `max_concurrent_serves` (if it is equal or larger, one source can use up the total). The note about putting a CDN in front of the CMS in the next item applies here too |
| `requests_per_ip_per_minute` | 1200 | Limit on media requests per minute from one source IP address (a /64 for IPv6). Beyond it, the answer is 429. 0 turns counting off. **If you put a CDN in front of the CMS, add the CDN to `trusted_proxies`.** Otherwise, all requests from the CDN are counted together and get 429 |
| `transform_widths` | `[320, 640, 960, 1280, 1920]` | The widths that can be requested when shrinking an image (up to 32 values, 1–8192, no duplicates). An empty list `[]` turns image conversion off |
| `max_concurrent_transforms` | Half the number of CPUs (at least 1) | Limit on the number of images converted at the same time. Requests beyond it do not wait, and get 503 (with `Retry-After`) |

**We recommend serving media from a different domain than the admin UI (for example, `https://media.example.com`).** Even without this setting, headers that forbid running scripts are added, but a separate domain is safer.

Media used in drafts and private entries can also be fetched by anyone who knows the URL. The names are random and cannot be guessed. Deleting a media item also deletes its file.

### Image conversion

Adding `?w=640` to an image URL returns the image shrunk to that width, and `?w=640&format=webp` returns it as WebP. Only the widths in `transform_widths` are accepted (others get 400), and an image is never made larger than the original. `url(width:, format:)` and `widths` in the delivery API, and `srcset` in the HTML of entry bodies, are also built from this list.

- A converted image is created and saved to storage the first time it is requested, and the saved one is returned from then on. It does not count toward the workspace's media size.
- If a conversion takes longer than `processing_timeout_seconds`, the answer is 503 (with `Retry-After`) for now. The conversion continues in the background and its result is saved, so requests made after it finishes get the image. While it continues, it counts toward the number of images converted at the same time, and the same conversion is not started again.
- When you delete the original image, the converted images also stop being returned immediately, and are deleted later.
- Changing the widths does not convert anything again. New widths are created when they are requested. Images in widths that are no longer used remain (they are deleted together with the original image).
- Conversion uses CPU. If a server with few CPUs returns many 503s, put a CDN in front so that it is not asked to convert the same image repeatedly.

### S3-compatible storage (`[media.s3]`)

Media is stored in S3-compatible storage (AWS S3, Cloudflare R2, SeaweedFS and so on) instead of a local directory. Delivery still goes through the CMS (visitors never see the URL of the storage).

```toml
[media.s3]
endpoint = "https://s3.ap-northeast-1.amazonaws.com"
bucket = "yomi-media"
region = "ap-northeast-1"
path_style = true
access_key_id = "AKIA..."
secret_access_key_file = "s3-secret-access-key"
```

| Item | Default | Description |
|---|---|---|
| `endpoint` | Required | The endpoint. Write only the scheme and the host (and port). Paths and credentials are not allowed |
| `bucket` | Required | The bucket name (3–63 characters: lowercase letters, digits, `.` and `-`) |
| `region` | `us-east-1` | The region. `auto` for Cloudflare R2 |
| `path_style` | `true` | `true` sends requests to `<endpoint>/<bucket>/…`, `false` to `<bucket>.<endpoint host>/…` |
| `access_key_id` | Required | The access key ID |
| `secret_access_key_file` | Required | The file that contains the secret access key. **It cannot be written directly in the configuration file** |

- The traffic goes through the [outbound traffic](#outbound-traffic-egress) layer. **For internal storage on the same network (such as your own SeaweedFS), add `host:port` to `egress.internal_destination_exceptions`.** Otherwise nothing can be sent. Only destinations listed there can be used over http (in production, the server does not start with any other destination that is not https).
- Give the key only the permissions to read, write, delete and list in that bucket.
- The server starts even if the storage cannot be reached. Meanwhile, media delivery and uploads return 503. Files are not saved locally instead.
- Use the bucket only for the CMS. Deleting a workspace deletes everything under that workspace's prefix.

#### Moving from local storage

The layout inside the storage is the same for local storage and S3 (`<workspace>/<file>`, and `<workspace>/variants/…` for converted images). There is no command for moving. Copy the contents of `root` to the top level of the bucket with [rclone](https://rclone.org/) or similar.

1. Stop the server (so that uploads made during the move are not lost).
2. Copy the contents of `root` to the bucket. Directories whose names start with `.deleted-` are in the middle of being deleted, so do not copy them.

   ```bash
   rclone copy /var/lib/yomi/media remote:yomi-media --exclude ".deleted-*/**"
   ```

3. Write `[media.s3]`, start the server, and check that the existing images are shown.
4. After checking, you can delete the local files. To go back, copy in the other direction and then remove `[media.s3]`.

## Delivery API (`[delivery]`)

Running a query has the following limits. Beyond them, the answer is `query_timeout` (503), `query_too_large` (422) or `delivery_busy` (503).

| Item | Default | Meaning |
|---|---|---|
| `max_query_seconds` | 15 | Time to run one query |
| `max_resolved_entries` | 10000 | Number of entries resolved in one query |
| `max_concurrent_queries_per_workspace` | 6 | Number of queries run at the same time for one workspace |
| `max_concurrent_queries` | 12 | Number of queries run at the same time in the whole instance (there are 16 DB connections in total) |

When two or more organizations have workspaces, one organization can run at most three quarters of `max_concurrent_queries` at the same time.

| Item | Default | Description |
|---|---|---|
| `max_depth` | 15 | Limit on query depth |
| `max_complexity` | 500 | Limit on query complexity |
| `build_key_requests_per_minute` | 600 | Requests with a key whose purpose is build |
| `server_key_requests_per_minute` | 6000 | Requests with a key whose purpose is server |
| `workspace_requests_per_minute` | 30000 | Requests for one workspace |
| `max_response_bytes` | 5242880 (5 MB) | Limit on the size of a response. Selecting the same field under the same name more than once (for example through fragments) appears once in the response, but a query is also refused when the total including the repeats exceeds four times this value |
| `shared_cache` | `false` | Whether to allow shared caches |
| `shared_cache_seconds` | 60 | How long a response stays in a shared cache |
| `query_check_unused_days` | 90 | Which queries are validated on deploy (queries that have not been used for longer than this are not validated) |

### Shared caches

With `shared_cache = true`, responses to registered queries that were run with a key that has only the `read` scope get `s-maxage`. Before you turn it on, understand the following.

- **Anyone who knows the URL can get a response held by a CDN, without an API key check.**
- The promise that an unpublished entry disappears immediately covers the CMS's own responses. Responses left in a CDN are outside the CMS. Use the webhooks for entry status to purge the CDN's cache.

## Answer API (`[answer]`)

| Item | Default | Description |
|---|---|---|
| `key_requests_per_minute` | 60 | Answers per minute for one key |
| `visitor_requests_per_minute` | 10 | Answers per minute for one visitor |
| `visitor_requests_per_day` | 100 | Answers per day for one visitor |
| `max_concurrent_answers_per_workspace` | 16 | Number of answers in progress at the same time for one workspace |
| `max_concurrent_answers` | 64 | Number of answers in progress at the same time in one server process |

Answers that are waiting for the LLM count as in progress. Questions over the limit are refused at once with `ANSWER_BUSY`. When two or more organizations have workspaces, one organization can have at most three quarters of `max_concurrent_answers` in progress at the same time.

While an answer reads entries and settings from the database, it also uses the same slots as [delivery API queries](#delivery-api-delivery). It does not use them while it waits for the LLM or for embeddings.

## Outbound traffic (`[egress]`)

Webhooks, audit log export, traffic from hooks, LLM, OIDC, S3-compatible storage for media, and [link and source checks](#link-and-source-checks-link_check) all go through this layer. Destinations must be https in principle, and nothing is sent to internal addresses (private, loopback, link-local, metadata servers and so on). Redirects are not followed. Environment variables such as `HTTP_PROXY` are not read.

| Item | Default | Description |
|---|---|---|
| `internal_destination_exceptions` | `[]` | Internal destinations allowed as exceptions, among the destinations set by server administrators (LLM, OIDC, the instance's audit log export destinations, S3-compatible storage for media). Sending over http is allowed too |
| `workspace_internal_destination_exceptions` | `[]` | Internal destinations allowed as exceptions, among the destinations decided by workspace or organization administrators (webhooks, traffic from hooks, audit log export destinations of workspaces and organizations, organizations' IdPs). Used for your own build server and so on |
| `extra_ca_files` | `[]` | Files with additional CA certificates (PEM) to trust |
| `connect_timeout_seconds` | 10 | Time limit for connecting |
| `request_timeout_seconds` | 30 | Time limit for one whole request |

Write both kinds of exceptions as host names or IP addresses. With a port, as in `ollama.internal:11434` or `[::1]:8080`, only that port is allowed.

List only the destinations and ports you need. Any workspace or organization administrator can send to a destination listed in `workspace_internal_destination_exceptions`.

These two lists of exceptions do not apply to link and source checks.

### Outbound proxy (`[egress.proxy]`)

```toml
[egress.proxy]
url = "http://proxy.example.com:3128"
connect_by = "ip"       # ip (default) or hostname
```

- `ip` asks the proxy to connect to the IP address that the CMS has checked. The connection stays pinned to the checked address.
- `hostname` is for proxies that relay only by host name. **The check before sending is still done, but whether attacks that change the name resolution after the check are stopped depends on the proxy.** For this reason, link and source checks do not run with `hostname` (there is a warning at startup).
- Proxy authentication is not supported. Do not write credentials in the URL.

## Link and source checks (`[link_check]`)

This feature regularly checks the external links in the bodies of published entries ([how to read the results](../editor/editor.md#link-and-source-checks)). **It runs by default.** If you update from a version without it, the first check starts in every workspace right after startup. The interval (7 days by default) and turning it off are set for each workspace in the admin UI. There is no setting that turns it off for the whole instance.

| Item | Default | Description |
|---|---|---|
| `internal_destinations` | `[]` | Internal destinations that the checks may connect to. Used for an in-house documentation site and so on. The format is the same as for the `[egress]` exceptions, but only https is allowed |
| `host_interval_seconds` | 5 | Interval between connections to the same host, in seconds. It is kept across all workspaces and processes together. At least 1 |
| `check_now_per_hour` | 1 | How many times per hour "Check now" can be used in one workspace. At least 1 |

```toml
[link_check]
internal_destinations = ["10.0.0.20:443"]
```

- **The CMS connects to a destination listed in `internal_destinations` from a link in an entry of any workspace, once the entry is published.** The content of the response is not shown, but whether the connection succeeded can be seen. List only the destinations and ports you need, as IP addresses if possible (if you write a host name, the address it resolves to is not checked).
- The checks identify themselves to other sites as `yomi-link-check/<version>` and read with GET. They do not reveal the URL of the CMS. They do not connect to URLs that `robots.txt` forbids for `yomi-link-check`. The contents of `robots.txt` are remembered for 24 hours.
- One round checks up to 2,000 URLs per workspace. The rest are left for the next round.
- No LLM is used, so no budget is spent.

## LLM (`[llm]`)

See [LLM settings](llm.md).

## Search (`[search]`)

| Item | Default | Description |
|---|---|---|
| `related_batch_hour_utc` | 18 | When the daily batch calculation of related entries starts (the hour in UTC. 18 is 3 a.m. in Japan) |

## Admin UI (`[admin]`)

| Item | Description |
|---|---|
| `dist_dir` | The directory with the admin UI files. Without it, the admin UI is not served (the admin API still works) |

## Embedded JS (`[scripts]`)

| Item | Default | Description |
|---|---|---|
| `memory_limit_bytes` | 134217728 (128 MB) | Memory limit for one run |
| `time_limit_ms` | 5000 | Time limit for synchronous runs (URL functions, and the hooks before saving and before publishing) |
| `async_time_limit_ms` | 30000 | Time limit for asynchronous hooks |

Each time a template function runs, `yomi-server` starts itself as a separate process to run it, and stops the whole process when a limit is exceeded. The server does not start under settings where it cannot start processes. If you limit the number of processes, for example with `TasksMax` in systemd, running functions alone may fail under load. The number running at the same time is at most the number of CPUs for synchronous runs (2 if there is only one CPU), and half of that for asynchronous hooks. The memory limit covers what the function uses. The program itself and the data passed between the processes come on top of it, so allow somewhat more than "the limit × the number running at the same time" in addition to the server itself.

## Jobs (`[jobs]`)

| Item | Default | Description |
|---|---|---|
| `lock_seconds` | 300 | How long a job that has been picked up stays hidden from other processes (10–3600 seconds). If the process running it crashes or is force-stopped, the remaining processes run it again after this time. It is extended automatically while the job is running, so you do not need to make it longer for slow jobs |

## Metrics (`[metrics]`)

| Item | Default | Description |
|---|---|---|
| `listen` | None (off) | The administrative port that returns metrics (for example, `127.0.0.1:9464`). There is no authentication, so do not expose it. See [Monitoring and audit logs](monitoring.md) |

## Audit log (`[audit]`, `[audit_export]`) and alerts (`[alerts]`)

See [Monitoring and audit logs](monitoring.md).
