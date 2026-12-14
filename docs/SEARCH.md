# Web search

Hadal exposes a `web_search` tool when a SearXNG endpoint is configured:

```toml
[tools]
search_url = "http://127.0.0.1:8080"
search_results = 5
```

`search_url` may be the instance root or a full `/search` endpoint. Hadal adds
`/search` when needed and requests `format=json`. SearXNG must have the JSON
format enabled in its `settings.yml`:

```yaml
search:
  formats:
    - html
    - json
```

The tool returns numbered titles, URLs and snippets, capped at 10 results and
12,000 characters. `limit` can be set per call (1–10). There is no provider API
key; you run or trust a SearXNG instance.

## What it is not

- No hosted search provider (Brave, Tavily, Google) adapter; only SearXNG's JSON
  shape.
- No page fetching, ranking, deduplication, caching or citation verification.
  Use `http_fetch` on a returned URL for the full page.
- No query expansion or multi-query search; one query per call.
- The endpoint is operator-configured and trusted. There is no SSRF allowlist;
  do not expose `search_url` to untrusted users.
- A missing or non-JSON endpoint fails the tool call; it is not silently treated
  as "no results".
