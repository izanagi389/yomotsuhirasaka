<!-- source-sha256: a95b6b75e846c670f6378bb5f07f989034bbdfe349ba39733bcaaec12a2f302c -->
# Answer API (chatbot)

This API answers visitors' questions with sources, based only on published entries. No UI components are provided. Your site builds the screen.

**Call it only between servers.** There is no public key that browsers can use. Only your site's server holds the answer key. Every call costs money for the LLM (within the workspace's budget for visitor answers).

## Before you start

- A server administrator sets `[llm] chat_model` and the ceiling of the answer budget ([LLM settings](../operator/llm.md)).
- For entries to be used as sources, fields in the template need `searchable: true`.
- Issue a key with the "Answer API" permission under "Administration" → "Delivery API keys".

## Using it with the Nuxt module

If you set `answer`, a route on your site's server (`POST /_yomi/answer` by default) calls the CMS and relays the SSE as it is. Put the answer key in `NUXT_YOMI_ANSWER_KEY` (it goes into the private configuration). This needs your site's server, so it cannot be used with `nuxt generate` (the build stops).

```ts
// nuxt.config.ts
yomi: { answer: { ipHeader: "cf-connecting-ip" } }
```

```vue
<script setup lang="ts">
const { state, ask, stop } = useYomiAnswer();
const question = ref("");
</script>

<template>
  <form @submit.prevent="ask(question, 'en')">
    <input v-model="question" maxlength="500" aria-label="Question" />
  </form>
  <YomiAnswerText v-if="state.text" :text="state.text" :sources="state.sources" />
  <ol v-if="state.phase === 'done'">
    <li v-for="s in state.sources" :key="s.citation"><a :href="s.anchor ? `${s.url}#${s.anchor}` : s.url">[{{ s.citation }}] {{ s.breadcrumb.join(" › ") || s.url }}</a></li>
  </ol>
  <p v-if="state.error?.code === 'ANSWER_BUDGET_EXHAUSTED'">Answers are not available right now.</p>
</template>
```

| Option | Description |
|---|---|
| `route` | The route on your site's server (`/_yomi/answer` by default). Send the JSON `{ "question": "…", "locale": "en" }` to it with `POST` |
| `ipHeader` | The header to read the visitor's IP address from. Write only a header that is added by the CDN or reverse proxy in front |

- The route uses SSE, and returns events in the order `verdict` (if `answerable` is false, no text follows) → `delta` (a piece of the text) → `final` (the final verdict). If `error` arrives, the stream ends there. When the CMS refuses the question, for example because the budget has run out, `error` can be the first event.
- Errors are passed to the browser only as codes: `RATE_LIMITED`, `ANSWER_BUDGET_EXHAUSTED`, `QUESTION_EMPTY`, `QUESTION_TOO_LONG`, `QUESTION_REFUSED`, `LOCALE_NOT_SUPPORTED`, `LLM_UNAVAILABLE`, `ANSWER_BUSY`, `ANSWER_FAILED`. If the request is refused before the stream starts, a status code and `{ "code": "…" }` are returned (429 and `Retry-After` for rate limits).
- The route refuses requests whose `Content-Type` is not `application/json` (415), and requests that the browser marks as sent from another origin (a `Sec-Fetch-Site` other than `same-origin`. 403), with `ANSWER_FAILED`. This is so that pages on other sites cannot use up a visitor's limit or the budget. `useYomiAnswer` works as it is.
- The visitor identifier is the visitor's IP address put through HMAC-SHA256 with the answer key. The IP address itself is not sent to the CMS. Behind a CDN or reverse proxy, set `ipHeader`. Otherwise, all visitors share one limit.
- `<YomiAnswerText>` renders only paragraphs, lists, bold, links (http and https only), inline code and code blocks, without using `v-html`. It does not render images. Headings become bold paragraphs. It adds no classes or styles.
- `[n]` in the text is a link to the section of the source with the same `citation` (`<sup><a href="url#anchor">[n]</a></sup>`). You can replace it with the slot `#citation="{ n, source, href }"`.
- The response has `Cache-Control: no-store`. The module registers the answer query (you cannot use the name `yomi/queries/yomiAnswer.graphql`).

## Relaying it yourself

### How to call it

Call it as a registered query of the delivery API, **with POST** (GET returns `answer_requires_post`). You need a key with the `answer` scope. A `read` key cannot call it.

```graphql
query Ask($q: String!, $locale: String!, $visitor: String) {
  answer(question: $q, locale: $locale, visitorId: $visitor) {
    status text truncated
    sources { citation entryId locale url anchor breadcrumb versionId lastReviewedAt reviewExpired }
  }
}

subscription AskStream($q: String!, $locale: String!, $visitor: String) {
  answerStream(question: $q, locale: $locale, visitorId: $visitor) {
    __typename
    ... on YomiAnswerVerdict { answerable sources { citation entryId locale url anchor breadcrumb versionId lastReviewedAt reviewExpired } }
    ... on YomiAnswerDelta { text }
    ... on YomiAnswerFinal { status text truncated sources { citation entryId locale url anchor breadcrumb versionId lastReviewedAt reviewExpired } }
  }
}
```

- `answerStream` returns SSE (the "distinct connections" mode of GraphQL over SSE. The data of each `event: next` is a GraphQL response, and `event: complete` comes last).
- Questions can be up to 500 characters. **Always pass the locale.** The CMS does not guess the locale from the question.
- Answers are Markdown. **Always escape them before displaying them.** Do not put them directly into `v-html` or `innerHTML`.

### The visitor identifier

Pass a value for each visitor in `visitorId`, **as a hash** (up to 128 characters). The CMS only counts requests with it and does not store it. Without it, one visitor could use up the whole budget and nothing would stop them.

### Rules for relaying

- **Do not pass `cached` (whether the answer came from the answer cache) to visitors.** It would reveal whether someone has asked the same question. The Nuxt module does not even select it in the query.
- Do not pass on the CMS's error messages as they are. Show your own text based on the code.
- Limit the number of requests on your site too.
- Refuse requests whose `Content-Type` is not `application/json`, and requests whose `Sec-Fetch-Site` is not `same-origin` (let requests without the header through). This keeps pages on other sites from calling the route.
- Do not cache answer responses.

## What an answer contains

- If the entries do not have the answer, the status is `NO_INFORMATION` and the text is the workspace's fixed text. The LLM's general knowledge is not used to answer.
- The CMS's code replaces an answer without citations with "No information". This check cannot be turned off.
- If the streamed text cites a source that was not in the verdict, the status in `final` is `VIOLATION_DETECTED`, and those citation marks are removed from the text. If the text has no valid citation at all, `final` is `NO_INFORMATION`, even after pieces of text have arrived. **When `final` arrives, whatever its `status`, replace the text so far with the text of `final`.**
- The only URLs left in an answer are URLs written in the sections used as sources, and URLs on the same site (origin) as the sources. For other links, only the text is left.
- Entries past their review deadline are also used as sources. If `reviewExpired` of a source is true, it is a good idea to say so on the screen.
- If `truncated` is true, the answer was cut off at the CMS's length limit (4,000 characters).

## Returned types

`answer` returns `YomiAnswer`. `answerStream` returns a series of `YomiAnswerEvent` (one of `YomiAnswerVerdict`, `YomiAnswerDelta` and `YomiAnswerFinal`), so tell them apart with `__typename`.

The CMS tests compare the tables here with the schema.

### `YomiAnswer`

| Field | Type | Description |
|---|---|---|
| `status` | `YomiAnswerStatus!` | Whether the question was answered |
| `text` | `String!` | The text of the answer (Markdown). For `NO_INFORMATION`, the workspace's fixed text. Escape it before displaying it |
| `truncated` | `Boolean!` | Whether it was cut off at the length limit |
| `cached` | `Boolean!` | Whether it came from the answer cache. Do not pass this to visitors |
| `sources` | `[YomiAnswerSource!]!` | Sources |

### `YomiAnswerFinal`

The final verdict, which arrives at the end of the stream. The fields are the same as in `YomiAnswer`.

| Field | Type | Description |
|---|---|---|
| `status` | `YomiAnswerStatus!` | Whether the question was answered |
| `text` | `String!` | The final text. Replace the text that has arrived so far with this |
| `truncated` | `Boolean!` | Whether it was cut off at the length limit |
| `cached` | `Boolean!` | Whether it came from the answer cache. Do not pass this to visitors |
| `sources` | `[YomiAnswerSource!]!` | Sources |

### `YomiAnswerVerdict`

The verdict that arrives at the start of the stream. If `answerable` is `false`, no pieces of text arrive.

| Field | Type | Description |
|---|---|---|
| `answerable` | `Boolean!` | Whether the question can be answered from the entries |
| `sources` | `[YomiAnswerSource!]!` | Sources |

### `YomiAnswerDelta`

A piece of the text.

| Field | Type | Description |
|---|---|---|
| `text` | `String!` | The next part of the text |

### `YomiAnswerSource`

A section of a published entry that the answer is based on.

| Field | Type | Description |
|---|---|---|
| `citation` | `Int!` | The number of the citation mark in the text, such as `[1]` |
| `entryId` | `ID!` | Entry ID |
| `locale` | `String!` | Locale |
| `url` | `String` | Public URL (without an anchor). To link to the section, use `url#anchor` |
| `anchor` | `String` | Anchor ID of the section. `null` if the place has no anchor, such as body text before the first heading (link to `url` alone) |
| `breadcrumb` | `[String!]!` | The headings that lead to the section |
| `versionId` | `ID!` | ID of the published version used as the source |
| `lastReviewedAt` | `String` | When the content was last verified |
| `reviewExpired` | `Boolean!` | Whether the review deadline has passed |

### `YomiAnswerStatus`

| Value | Description |
|---|---|
| `ANSWERED` | The question was answered |
| `NO_INFORMATION` | The entries do not have the answer |
| `VIOLATION_DETECTED` | The streamed text broke the citation rules. Display the final text |

## Rate limits

| Unit | Default | Beyond the limit |
|---|---|---|
| Per key | 60 per minute | 429 `answer_rate_limited` |
| Per visitor | 10 per minute, 100 per day | 429 `visitor_rate_limited` |

The values are decided by the server settings in [`[answer]`](../operator/config.md#answer-api-answer). Requests also count toward the rate limits of the delivery API. For the list of errors, see [Error codes](../reference/error-codes.md#graphql-errors-answer-api).

## About privacy

Visitors' questions are sent to the LLM endpoint (after masking things with a fixed format, such as email addresses, phone numbers and IP addresses). **Things written freely, such as names and postal addresses, cannot be masked.** State this in your site's privacy policy. For highly confidential sites, we recommend a local LLM ([LLM settings](../operator/llm.md)).
