<!-- source-sha256: 5d7505446714036e0a4d991ae60235defce5301d22bfbdd037837f3e89724db8 -->
# Glossary

| Term | Meaning |
|---|---|
| Instance | One running CMS: its server and its database. It runs as one process or several |
| Workspace | The unit that holds the data of one independent site inside an instance. It belongs to exactly one organization. Each workspace has its own data, search data, budget and audit log |
| Organization | A unit that groups workspaces and members, such as a company or a department. Each organization has its own templates, limits, single sign-on and audit log. Installing the CMS creates one "default organization" |
| Server administrator | A person who manages the whole instance. They can create organizations and manage all of them |
| Organization administrator | A person who manages one organization: its members, workspaces, templates and single sign-on |
| Template | A set of files that describes the structure of a workspace (content types, fields, locales and functions). It is kept in `templates/<name>/` in the repository |
| Manifest | The single JSON file that the CLI builds from a template. This is what the server receives |
| Deploy | To apply a template to one organization on the server. It takes effect in every workspace of that organization that uses the same template |
| Content type | A kind of entry (for example, `post`) |
| Translation group | The set of entries that are the same entry in different locales |
| Draft | Content being edited. It is saved automatically, and stays private until you publish it |
| Version | A record of an entry at the time it was published. Each publication creates one |
| Fixed anchor ID | An ID given to a heading that never changes. It is used for links to sections and for sources |
| Publish as correction | To publish while recording that the change corrects an error. The correction note and the affected sections are made public. The previous text and the diff are not |
| Erasing the body of a version | Removing only the body of a version from every API, while keeping the record of its number and date |
| Freshness | The last verified date and the review deadline. They record whether the content is still correct |
| Link and source checks | A feature that regularly checks the external links in published entries, and tells you about broken links and changes in the sources |
| Delivery API | The GraphQL API that your site's server uses to read entries |
| Persisted query | A query registered on the server in advance. In production, the delivery API runs only persisted queries |
| Delivery API key | A key for using the delivery API (it starts with `yomi_key_`). It is issued per workspace |
| Personal token | A token that belongs to one person, for use with the CLI or MCP (it starts with `yomi_pat_`). Issue one in the admin UI under "Account" → "Personal tokens" |
| Preview token | A token that can read only the draft of one entry, for a short time (it starts with `yomi_prv_`) |
| Answer API | The API that answers visitors' questions from published entries, with sources |
| Relay server | Your site's server, which stands between visitors and the CMS. Browsers must not call the CMS |
| Verdict-first streaming | A method that returns whether the question can be answered before the answer itself, and streams the text only after checking it |
| Question log | A record of the questions that could not be answered, and of daily counts. By default, the questions are not kept and only the counts are |
| Group | In the question log, unanswered questions with similar meanings gathered into one. The most frequent question is its heading |
| Embedding | A list of numbers used to calculate how close entries or questions are in content. It is used for search, related entries and grouping similar questions |
| Chunk | A piece of an entry, divided into the unit for which an embedding is created |
| Budget | The limit on the number of LLM tokens a workspace can use. There are three: visitor answers, editor assist and embeddings |
| Ceiling | The highest value a workspace can set as its budget limit. A server or organization administrator decides it |
| Heavy permission | A permission that can be granted to an individual in addition to the defaults of their role |
| Reauthentication | Confirming your identity again before a sensitive operation (shown on screen as "Confirm it's you") |
| Shared outbound HTTP layer | The layer that all traffic from webhooks, LLM, OIDC and hooks goes through. It does not send to internal destinations |
| Internal destination exception | An internal destination that is allowed as an exception for outbound traffic. Used for a local LLM or an in-house identity provider |
| Audit log | A record of sensitive operations. It is append-only, and even administrators cannot edit or delete it |
