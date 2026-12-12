# Skills over MCP

Status: Implemented.

Decision: [ADR-0015](../../adr/0015-skills-over-mcp.md).

## Contract

The server advertises Resources and `io.modelcontextprotocol/skills: {}`. Native
rmcp handles protocol metadata and dual-era serialization. No new tools are added.

`skills/list` returns the complete embedded catalog. `skills/get` accepts exactly
one published `SKILL.md` URI. Both return `resultType: complete`, `ttlMs: 300000`
and `cacheScope: public` on MCP 2026-07-28. Unknown skills and unsupported cursors
return Invalid params (-32602).

Every entry carries verbatim frontmatter and all files exactly once, including
`SKILL.md`, with `sha256:<lowercase hex>` digests and raw UTF-8 byte sizes. Reads
return the exact embedded text as `text/markdown` with the same cache hints.
Unknown, traversal, query-string and noncanonical aliases are rejected; there is
no filesystem access. Missing resources retain rmcp's version-specific mapping.

`resources/list` includes each skill entrypoint with its name and description.
Supporting references are discovered from manifests and Markdown links, and read
individually. `resources/directory/read` is not enabled. Skill reads never fetch
athlete data; HTTP authentication still wraps the MCP endpoint.

## Content

One skill covers each of the nine intents, named `intervals-<intent-name>` with
hyphens replacing underscores. A tenth, `intervals-raw-data`, covers the two-tool
read-only fallback. Entrypoints state when to use the intent and its key decision
boundaries. References cover scenario-specific interpretation and write safety.

Do not publish development skills, secrets, per-athlete content or duplicated tool
schemas. Entrypoints route decisions; references hold conditional procedures.

## Verification

Exercise discovery, list/get equality, every manifest read and digest, exact
frontmatter, cache fields, unsupported cursors and invalid URIs through modern
HTTP. Exercise resource fallback and skill retrieval through STDIO. Verify every
reference resolves and embedded files equal packaged skill files. Run the
skill-creator validator, fmt, strict Clippy and all-feature workspace tests.
