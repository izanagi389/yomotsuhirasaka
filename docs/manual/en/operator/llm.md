<!-- source-sha256: 3cb21e4b9757a0546710cd5d917db86be9073565600a9fe18625f87aa3d703e4 -->
# LLM settings

Both embeddings and answer generation use an external OpenAI-compatible API. No model runs inside the CMS process. Besides OpenAI, you can use local runtimes such as Ollama, llama.cpp, vLLM and LM Studio through the same interface.

If you do not write `[llm]`, neither embeddings nor answers are created (only keyword search works). This cannot be changed from the admin UI.

## Endpoint

```toml
[llm]
base_url = "https://api.openai.com/v1"     # https only (http only for internal destination exceptions)
api_key = "…"                              # Required
embedding_model = "text-embedding-3-small"
embedding_dimensions = 1536                # 1-2000
chat_model = "…"                           # Model that generates answers. Without it, the answer API and AI assist are unavailable
# vision_model = "…"                       # Optional. Model that reads images (alt text suggestions). Without it, alt text suggestions are unavailable
# Prices (optional, per million tokens). If set, estimates and screens also show costs
# embedding_price_per_million_tokens = 0.02
# chat_input_price_per_million_tokens = 0.5
# chat_output_price_per_million_tokens = 1.5
```

After writing it, restart and check that the endpoint can be reached (only the result and the status code are shown, not the body of the other side's response).

```bash
docker compose exec yomi yomi-server llm-check --config /data/config.toml
```

## Default budget ceilings

If you do not write them, they are 0 and **the LLM is not called.** The ceiling of each workspace is [set in the admin UI](workspaces.md#budget-ceilings). They are numbers of tokens, counted per calendar month and day in UTC.

```toml
[llm]
default_workspace_embedding_tokens_per_month = 1000000
default_workspace_embedding_tokens_per_day = 100000
default_workspace_answer_input_tokens_per_month = 1000000
default_workspace_answer_input_tokens_per_day = 100000
default_workspace_answer_output_tokens_per_month = 200000
default_workspace_answer_output_tokens_per_day = 20000
default_workspace_assist_input_tokens_per_month = 500000
default_workspace_assist_input_tokens_per_day = 50000
default_workspace_assist_output_tokens_per_month = 100000
default_workspace_assist_output_tokens_per_day = 10000
```

The numbers above only show the format. Choose yours to match the prices and the size of your site. For implementations that do not return usage, the count is estimated on the high side from the number of characters.

### The model that reads images

`vision_model` is used for alt text suggestions, which are part of editor assist. The endpoint and API key are the same as for `chat_model`. Choose a model that accepts image input in the OpenAI-compatible API (a `data:` URL in `image_url`). It can also be set in a workspace's override of the LLM settings.

- What is sent is one image from the body of the draft (JPEG, PNG or WebP of up to 5 MB. For a GIF, its first frame as PNG) and the paragraphs around it. SVG is not accepted as media, so it is never sent.
- Image input is estimated at 1,600 tokens per image and reserved from the "Editor assist budget", and settled after the call with the usage the other side reports.

## Local LLMs

**We recommend a local LLM for sites with highly confidential content.** This is because the following is sent to an external provider.

| Feature | What is sent |
|---|---|
| Creating embeddings | The contents of the searchable fields. When you start creating the question log's embeddings again, also the unanswered questions (after masking) |
| Answers | The visitor's question (after masking), and the fragments of entries used as the basis |
| Editor assist | **Unpublished drafts**, fragments of entries, unanswered questions (after masking) and, for alt text suggestions, **images** (one at a time) |

The host of a local LLM has an internal address, so it cannot be reached as is. Add it to the exceptions.

```toml
[egress]
internal_destination_exceptions = ["ollama.internal:11434"]

[llm]
base_url = "http://ollama.internal:11434/v1"
api_key = "local"
```

### The limits of masking

Before a visitor's question is sent, text in fixed formats such as email addresses, phone numbers and IP addresses is masked. **Free-form text such as names and postal addresses cannot be masked.** Each workspace can set words to refuse, but this does not stop all personal information. If your site offers a chatbot to the public, say so in your privacy policy.

## Endpoints per organization and workspace

For each item of the endpoint and model settings, the first one that is set is used, in the order workspace → organization → configuration file.

The configuration file lists the endpoints and models that organizations and workspaces may use. Organizations and workspaces only choose by name, and cannot write a URL (this prevents attacks that make the CMS send requests to internal servers).

```toml
[[llm.allowed_endpoints]]
name = "OpenAI"
base_url = "https://api.openai.com/v1"

[[llm.allowed_embedding_models]]
model = "text-embedding-3-small"
dimensions = 1536
embedding_price_per_million_tokens = 0.02
```

Whether a workspace may override the settings is decided for each workspace, with "Allow this workspace to override the LLM settings (server administrator)" under "Budget". Whether an organization may is decided for each organization, under "Organization settings" → "Basics and limits" ([Allowing LLM settings](organizations.md#allowing-llm-settings)). The two are separate, and both are off at first.

- API keys are set by the administrators of each organization or workspace, and stored encrypted in the DB. They are never shown after being saved.
- **It is also possible to change only the model name.** In that case, the endpoint and key of the settings one level up are used, so if an expensive model is chosen, the charges on that key go up (because budgets are counted in tokens).
- Organization administrators can forbid overrides for all workspaces of their organization at once.
- Ceilings and [organization limits](organizations.md#limits) apply in the same way when an organization or workspace uses its own key.
- Settings that use an endpoint you have removed from the allowed list are not used, and the settings one level up apply.

## Changing the embedding model

1. Write the new model in the configuration and restart. Nothing happens from writing it alone.

   ```toml
   [llm.next_embedding]
   model = "text-embedding-3-large"
   dimensions = 1024
   # To change the endpoint, write both base_url and api_key (so that the current key is not sent to another destination)
   ```

2. Under "Server administration" → "Embedding model", check the number of chunks and the estimated tokens and cost for each workspace, and press "Start the switch".
3. Embeddings are created within each workspace's budget. If the budget runs out, creation pauses. Each workspace switches as soon as all of its embeddings are ready. Until then, search continues with the current model.
   Workspaces that have chosen their own embedding model, and workspaces that use a model chosen by their organization, are not included.
4. When all workspaces have switched, set `embedding_model` and `embedding_dimensions` to the new values and remove `[llm.next_embedding]`.

The number of dimensions is 1–2000 (the limit of pgvector indexes). It is checked against the length of the vectors in the response, so match it to what the model returns.
