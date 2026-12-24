<!-- source-sha256: 2d36a882c5f860ba3375c7164548936959fcbaee62b4688799f59618c94afa1a -->
# Manual for server administrators

This manual is for people who run the server.

## Contents

1. [Installation](install.md) (the official Docker Compose, the reverse proxy, the first server administrator, and verifying release signatures)
2. [Configuration file](config.md)
3. [Workspaces and users](workspaces.md) (creating workspaces, ceilings, recovering users)
4. [LLM settings](llm.md) (endpoints, budget ceilings, local LLMs, the limits of masking)
5. [Updating](update.md)
6. [Backup and recovery](backup.md)
7. [Monitoring and audit logs](monitoring.md)
8. [Incident response](incident.md) (what to stop, what to replace, and who to tell)
9. [Running several processes](scaling.md) (Compose with two processes, and load balancing with a reverse proxy)
10. [Organizations](organizations.md) (when several companies or departments share the server: creation, limits, domains, deletion)

## Overall approach

- The admin UI, admin API, delivery API and media are all designed to be exposed to the internet. The CMS has no IP address restriction or VPN feature. Protection comes from measures in the application (rate limits, multi-factor authentication, accepting only registered queries, and so on).
- **The application cannot stop attacks that saturate the network line itself (L3/L4 DDoS).** Leave those to a CDN or your cloud provider's protection.
- You run only the Rust server and PostgreSQL. Node.js is not needed in production.
- One instance can run as one process or as several ([Running several processes](scaling.md)).
- The system assumes that administrators of different workspaces, and of different [organizations](organizations.md), do not trust each other. Server administrators are trusted operators. When a server administrator works on a workspace's data, it is recorded in that workspace's audit log.

For the meaning of permissions and errors, see the [shared reference](../reference/README.md).
