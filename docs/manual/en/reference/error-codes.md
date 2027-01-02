<!-- source-sha256: 7c46c4080ba2b8bfb883fc98e06dc79f618e5618127b129019a7a81f0d91a1bb -->
# Error codes

## Errors from the admin API and the entry point of the delivery API

The body is `{"error": "<code>", "message": "<description in English>"}`. Programs should check the code. The admin UI chooses its own text from the code.

How status codes are used: authentication failures are 401, permission and CSRF failures are 403, things not found are 404, validation failures are 4xx, rate limits are 429 (with a `Retry-After` header), and draft revision mismatches are 409.

### Authentication and sessions

| Code | Status | Meaning |
|---|---|---|
| `unauthenticated` | 401 | You are not signed in |
| `invalid_credentials` | 401 | The email or password is wrong (the response does not say which) |
| `invalid_mfa_code` | 401 | The multi-factor authentication code is wrong |
| `invalid_passkey` | 422 | The passkey could not be verified |
| `no_passkeys` | 409 | No passkeys are registered |
| `passkey_already_registered` | 409 | This passkey is already registered |
| `passkey_confirmation_required` | 403 | Confirm with a passkey you have already added (when you add or remove a passkey) |
| `too_many_passkeys` | 409 | The limit on the number of passkeys has been reached |
| `passkeys_unavailable` | 503 | Passkeys are not available on this server |
| `mfa_required` | 403 | You have not set up the multi-factor authentication that administrative operations need |
| `mfa_setup_required` | 403 | Everyone must use multi-factor authentication. Set it up first |
| `mfa_already_enabled` | 409 | The authenticator app is already set up |
| `mfa_not_enabled` | 409 | Multi-factor authentication is not set up |
| `reauth_required` | 403 | Reauthentication is needed |
| `reauth_failed` | 403 | Reauthentication failed |
| `reauth_method_not_allowed` | 422 | You cannot reauthenticate with this method. Use a passkey or your usual multi-factor authentication |
| `csrf_failed` | 403 | There is no CSRF token |
| `csrf_already_issued` | 409 | The CSRF token has already been issued. Sign in again |
| `forbidden_origin` | 403 | The request came from a different origin |
| `session_required` | 403 | This operation is available only in an admin UI session |
| `invalid_current_password` | 403 | The current password is wrong |
| `weak_password` | 422 | The password does not meet the rules |
| `breached_password` | 422 | The password is on a list of leaked passwords |
| `invalid_token` | 400 | The reset or invitation link is invalid or has expired |
| `oidc_not_configured` | 404 | SSO is not configured |
| `oidc_unavailable` | 503 | SSO is unavailable because of a problem in the outbound HTTP settings |
| `idp_unreachable` | 502 | The identity provider cannot be reached, or there is a problem in its settings |
| `organization_session_restricted` | 403 | This operation is not allowed because you signed in with your organization's single sign-on. Sign in another way |
| `organization_sso_required` | 403 | This organization requires single sign-on. Sign in again through its single sign-on. Invitations are also accepted that way |
| `organization_sign_in_needed` | 403 | To change the single sign-on requirement or its exemptions, sign in again through the organization's current single sign-on |
| `too_many_connections` | 429 | There are too many real-time connections |

### Permissions and membership

| Code | Status | Meaning |
|---|---|---|
| `forbidden` | 403 | You do not have permission for this operation |
| `not_found` | 404 | Not found (workspaces you have no access to give the same response) |
| `insufficient_scope` | 403 | The key or token does not have the needed scope |
| `server_admin_target` | 403 | Server administrators can be recovered only with the server's CLI |
| `deploy_scope_forbidden` | 403 | You cannot issue a token with the deploy scope for the chosen organization. Only server administrators and the administrators of that organization can |
| `deploy_scope_exclusive` | 422 | The deploy scope cannot be combined with other scopes |
| `mcp_scope_exclusive` | 422 | The MCP scopes (`mcp` and `mcp-draft`) cannot be combined with other scopes |
| `last_sign_in_method` | 409 | The link cannot be removed because you would have no way left to sign in |
| `deploy_forbidden` | 403 | Deploying needs a token with the deploy scope that belongs to a server administrator or organization administrator who has set up multi-factor authentication |
| `smtp_required` | 403 | SMTP is not configured, so only server administrators can issue invitations and resets |
| `sso_only_user` | 403 | This person signs in only with single sign-on. They recover access through the identity provider, or ask a server administrator |
| `account_mail_rate_limited` | 429 | The invitations and resets sent in this workspace or organization have reached the hourly limit. Try again after the number of seconds in `Retry-After`, or ask a server administrator |
| `account_exists` | 409 | An account with this email already exists. Sign in, then accept the invitation |
| `already_member` | 409 | This person is already a member |
| `last_admin` | 409 | A workspace needs at least one admin |
| `last_organization_admin` | 409 | An organization needs at least one administrator |

### Organizations

Other organizations, and organizations you do not manage, give the same `not_found` (404) as organizations that do not exist.

| Code | Status | Meaning |
|---|---|---|
| `slug_taken` | 409 | Another organization uses this short name |
| `default_organization` | 409 | The default organization cannot be deleted |
| `no_template` | 409 | A workspace cannot be created because the organization has no deployed template |
| `workspace_limit_reached` | 409 | The organization has reached its limit on the number of workspaces |
| `client_secret_required` | 400 | The client secret is needed when you first configure the provider, and when you change the issuer or client ID |
| `sso_required` | 409 | While single sign-on is required, the provider cannot be changed or removed. Only the client secret can be changed |
| `self_exemption_not_allowed` | 403 | You cannot exempt yourself from the single sign-on requirement. Ask another administrator |
| `domain_taken` | 409 | This domain is assigned to another organization |
| `domain_used_by_instance` | 409 | This domain is listed in `auth.oidc.jit_domains` in the config file, so it cannot be assigned to an organization |
| `too_many_domains` | 409 | The organization has reached the limit on assigned domains (100) |

### Delivery API

| Code | Status | Meaning |
|---|---|---|
| `invalid_api_key` | 401 | There is no valid key in the `Authorization` header (a key of another workspace gives 404 `not_found`) |
| `credential_in_url` | 401 | The URL contains a key or token. Revoke the one you sent |
| `persisted_query_required` | 400 | Send the ID of a persisted query |
| `persisted_query_not_found` | 400 | No query is registered with that ID |
| `query_timeout` | 503 | The query ran longer than the limit |
| `query_too_large` | 422 | The query resolves too many entries. Reduce the number of items in lists or the depth of references |
| `delivery_busy` | 503 | The limit on queries running at the same time has been reached. Wait a moment and send it again |
| `batch_not_supported` | 400 | Only one query can be sent per request |
| `invalid_query` | 422 | The query is invalid, or exceeds the depth or complexity limit |
| `query_limit_reached` | 409 | The limit on the number of registered queries has been reached |
| `query_registration_rate_limited` | 429 | Too many new queries are being registered. Wait a while to register the rest |
| `response_too_large` | 422 | The response exceeded the size limit. Request fewer entries or fields, or remove repeated selections of the same fields (for example overlapping fragments) |
| `request_too_large` | 413 | The body sent to MCP exceeds the limit (64KB), or was cut off partway |
| `invalid_preview_token` | 401 | The preview token is invalid or has expired |
| `rate_limited` | 429 | The rate limit was reached. Send again after the number of seconds in `Retry-After` |

### Answer API (HTTP)

| Code | Status | Meaning |
|---|---|---|
| `answer_requires_post` | 405 | Answers must be requested with POST |
| `search_requires_post` | 405 | Searches must be sent with POST (so that search terms are not put in the URL) |
| `answer_rate_limited` | 429 | The rate limit on answers per key was reached |
| `visitor_rate_limited` | 429 | The rate limit on answers per visitor was reached |
| `visitor_id_invalid` | 400 | `visitorId` must be a string of up to 128 characters |
| `answer_test_rate_limited` | 429 | The rate limit on "Try an answer" was reached (10 per minute) |

### Deploys and schemas

| Code | Status | Meaning |
|---|---|---|
| `invalid_manifest` | 422 | There is a problem in the template |
| `database_busy` | 503 | A long query, a backup or similar is using the tables, so a deployment, a template switch, or the creation or deletion of a workspace could not proceed after waiting 10 seconds. Try again after it ends. After a failed creation, a partly created workspace may be in the list. If it is, delete it before you create the workspace again |
| `deploy_busy` | 429 | Another deployment to the same organization (including a dry run) is in progress, or the checks are busy with deployments of other organizations. Try again after the number of seconds in `Retry-After` |
| `too_many_long_requests` | 429 | Four deployments, imports and template switches by the same person are already in progress. Try again after the number of seconds in `Retry-After` (counted per server process) |
| `import_busy` | 429 | Another import for the same organization is in progress. Try again after the number of seconds in `Retry-After` (counted per server process) |
| `destructive_change` | 409 | There is a destructive change. Split it into adding, migrating the data and removing, in that order, or force it explicitly. For a template switch, it means you have not explicitly accepted that unmapped data will be removed |
| `breaks_registered_queries` | 409 | Registered queries would break. For a deploy, nothing was applied to any workspace. Fix the site's queries and register them again, or force it explicitly (which applies it to every workspace) |
| `migration_failed` | 409 | During a deploy, the migration of one workspace failed. Nothing was applied to any workspace |
| `template_not_deployed` | 422 | The template to switch to has not been deployed yet |
| `same_template` | 422 | The workspace already uses that template |
| `invalid_mapping` | 422 | The mapping for the template switch is wrong (a name that does not exist, a field of a different type, or something mapped twice) |
| `switch_failed` | 409 | The existing data does not satisfy the template to switch to (for example, a published entry has an empty required field) |
| `confirm_name_mismatch` | 422 | When deleting a workspace or an organization, the name you entered does not match |
| `server_admin_grant_only` | 403 | Only server administrators can grant or remove the "Switch templates" permission |
| `schema_not_deployed` | 409 | No schema has been applied to this workspace |

### Entries and publishing

| Code | Status | Meaning |
|---|---|---|
| `invalid_request` | 400 | The request is invalid |
| `invalid_entry` | 422 | Part of the entry's content cannot be accepted |
| `admin_rate_limited` | 429 | There are too many requests to the admin API. Wait a moment and try again |
| `too_many_versions` | 409 | The entry or the workspace has reached the limit on the number of versions. A server administrator can raise the limit |
| `entry_limit_reached` | 409 | The workspace has reached the limit on the number of entries |
| `revision_conflict` | 409 | Someone else saved first. Reload and try again |
| `entry_locked` | 423 | Someone else is editing. Take over editing before you save |
| `lock_lost` | 409 | Someone took over editing, or your editing lock expired |
| `slug_taken` | 409 | Another entry in the same locale uses the same value |
| `url_taken` | 409 | Another published entry uses the same URL |
| `alt_text_missing` | 422 | An image has neither alternative text nor the decorative image mark |
| `field_not_configured` | 409 | AI suggestions are not available because the content type has no summary or title field (`summaryField` or `titleField`) |
| `alt_text_unavailable` | 409 | Alt text suggestions are not available because there is no model that reads images, the image is not in the draft body, or the image cannot be sent (for example, it is over 5MB) |
| `url_function_failed` | 422 | There is a problem in the URL function. Ask the developer to fix it |
| `hook_failed` | 422 | There is a problem in the hook that runs before publishing. Ask the developer to fix it |
| `publish_rejected_by_hook` | 422 | The hook that runs before publishing stopped the publication |
| `conversion_failed` | 422 | There is a problem in the conversion function of a custom node. Ask the developer to fix it |
| `reference_cycle` | 422 | Following the parents leads back to this entry. Choose another parent |
| `reference_too_deep` | 422 | This entry, or an entry under it, would have more than 10 parents. Choose a parent nearer the top |
| `nothing_to_correct` | 409 | An entry that has never been published cannot be published as a correction |
| `not_published` | 409 | Verification can be recorded only for entries that have been published at least once |
| `cannot_schedule_correction` | 422 | Corrections cannot be scheduled |
| `invalid_publish_at` | 422 | The scheduled time is invalid |
| `no_schedule` | 409 | Nothing is scheduled |
| `invalid_unpublish_at` | 422 | The end of publication is invalid. It must be within five years from now, and after the scheduled publication time |
| `nothing_to_unpublish` | 409 | The end of publication cannot be scheduled for an entry that is neither published nor waiting for its scheduled publication |
| `no_unpublish_schedule` | 409 | No end of publication is scheduled |
| `review_already_open` | 409 | There is already an open review request |
| `no_open_review` | 409 | There is no open review request |
| `invalid_reviewer` | 422 | The reviewer must be an admin or editor other than the person who made the request |
| `invalid_comment` | 422 | The length or characters of the comment are invalid |
| `version_is_published` | 409 | The published version cannot be erased |
| `translation_exists` | 409 | A translation for that locale already exists |
| `no_source` | 409 | There is no source entry |
| `invalid_link_check_settings` | 422 | The link check interval is invalid. Set it from 1 to 30 days, or turn checks off |
| `link_check_rate_limited` | 429 | The limit on using "Check now" was reached. Try again later |
| `link_check_outdated` | 409 | The state of the link changed before you pressed "Mark as seen". Look at the current state and try again |
| `link_checks_unavailable` | 409 | Link checks do not run because of the egress proxy setting (`connect_by = "hostname"`) |

### Media

| Code | Status | Meaning |
|---|---|---|
| `unsupported_media_type` | 415 | Only JPEG, PNG, GIF and WebP are accepted (judged by the contents of the file) |
| `invalid_image` | 422 | The file cannot be read as an image |
| `image_too_large` | 422 | The image has more pixels than the limit |
| `image_processing_timeout` | 422 | Processing the image took too long |
| `media_processing_busy` | 503 | The image cannot be accepted because many images are being processed. Wait a moment and try again |
| `file_too_large` | 413 | The file exceeds the size limit |
| `media_quota_exceeded` | 413 | This would exceed the media storage limit of the workspace or the organization |
| `media_in_use` | 409 | This media is used in entries |

### Webhooks and audit log export

| Code | Status | Meaning |
|---|---|---|
| `destination_not_allowed` | 422 | This destination cannot be used (only https URLs that resolve to a public address are allowed) |
| `too_many_webhooks` | 409 | The limit on the number of webhooks has been reached |
| `invalid_hook_secret` | 422 | The name or value of the hook secret is invalid |
| `too_many_hook_secrets` | 409 | The limit on the number of hook secrets (50) has been reached |
| `webhook_test_rate_limited` | 429 | There are too many test deliveries. The limit is 10 per minute for each webhook |
| `too_many_audit_sinks` | 409 | The limit on the number of export destinations has been reached |

### LLM and budgets

| Code | Status | Meaning |
|---|---|---|
| `budget_exceeds_ceiling` | 400 | The value exceeds the ceiling |
| `ceiling_exceeds_allocation` | 400 | The value exceeds the range that organization administrators can set. They can raise it up to the organization's limit (or the default in the config file if there is none). To go higher, ask a server administrator |
| `llm_override_not_allowed` | 403 | This workspace (or organization) is not allowed to override the LLM connection settings. A server administrator decides whether to allow it |
| `llm_override_forbidden_by_organization` | 403 | An organization administrator has forbidden overrides in the organization's workspaces |
| `invalid_llm_settings` | 422 | The LLM connection settings are invalid |
| `unknown_llm_endpoint` | 422 | Choose from the endpoints that a server administrator has allowed |
| `unknown_embedding_model` | 422 | Choose from the models that a server administrator has allowed |
| `no_next_embedding` | 409 | The model to switch to (`[llm.next_embedding]`) is not configured |
| `no_embedding_switch` | 409 | There is no model to switch to |
| `embedding_switch_server_admin` | 403 | Only server administrators can start the switch to the server's next model |
| `embedding_switch_organization_admin` | 403 | An organization administrator starts the switch to the embedding model chosen by the organization, for all its workspaces at once |
| `invalid_answer_settings` | 422 | The answer settings are invalid |
| `invalid_question_log_settings` | 422 | The question log settings are invalid |
| `question_grouping_busy` | 503 | Grouping similar questions is busy, and could not start within 10 seconds (at most one at a time per workspace, and two per server process. When two or more organizations have workspaces, also at most one per organization). Wait a moment and try again |
| `nothing_to_reembed` | 409 | There are no questions that need new embeddings. You also get this response when grouping by similar meaning is off, or when the embedding model is unavailable |

### Other

| Code | Status | Meaning |
|---|---|---|
| `internal_error` | 500 | Something went wrong on the server. The details are recorded only in the server's log |

## GraphQL errors (answer API)

The reason a question could not be answered is returned in `extensions.code` of the GraphQL error.

| Code | Meaning |
|---|---|
| `QUESTION_EMPTY` | The question is empty |
| `QUESTION_TOO_LONG` | The question is too long (the limit is 500 characters) |
| `QUESTION_REFUSED` | The workspace has decided not to answer this question. It is not sent to the LLM or for embedding, and it is not kept in the question log |
| `LOCALE_NOT_SUPPORTED` | This is not one of the template's locales |
| `ANSWER_UNAVAILABLE` | No model for generating answers is configured (`[llm] chat_model`) |
| `ANSWER_BUDGET_EXHAUSTED` | The visitor answer budget is used up |
| `LLM_UNAVAILABLE` | The LLM could not be called. Send the question again later |
| `ANSWER_BUSY` | The limit on answers in progress, or on queries running at the same time, has been reached. The LLM that writes answers was not called. Wait a moment and send the question again |
| `INTERNAL_ERROR` | Something went wrong on the server |

The final verdict of an answer (`status`) is not an error. There are three: `ANSWERED` (answered), `NO_INFORMATION` (the entries do not contain an answer) and `VIOLATION_DETECTED` (a rule was broken partway through the text, so it was replaced with the final text).

The codes that the Nuxt module's relay passes to the browser are listed in [Answer API](../developer/answer-api.md).

## CLI exit codes

The exit codes of the `yomi` command are listed in [Templates and the CLI](../developer/templates-and-cli.md).
