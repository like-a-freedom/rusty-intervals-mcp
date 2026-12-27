# ADR-0015: Serve coaching skills over MCP

Status: Accepted. Date: 2026-12-12.

## Context

Coaching workflows need guidance beyond a tool description. Shipping repository
development skills would expose unrelated instructions and require a local checkout.
MCP revision 2026-07-28 and the beta Skills extension (SEP-2640) provide native
discovery and content retrieval. rmcp 3.13.0 already implements the wire types.

## Decision

- Amend ADR-0014's Skills deferral. Use native `ServerHandler::list_skills` and
  `get_skill`, declare `io.modelcontextprotocol/skills`, and serve files through
  `resources/read`. Do not add skill-shaped tools or custom RPC dispatch.
- Embed a curated, athlete-independent catalog from the MCP crate's `skills/`
  directory. Explicit file allowlists prevent filesystem or repository exposure.
- Keep each entrypoint short; link scenario-specific references. Publish complete
  manifests with SHA-256 digests and UTF-8 byte lengths computed by rmcp.
- Author frontmatter as JSON flow mappings, a YAML subset, so serde_json can
  preserve every field without another dependency. Parse the embedded source,
  rather than maintaining a second metadata catalog.
- Return complete, public-cacheable results with a five-minute TTL. The small
  catalog fits one page; reject unsupported cursors instead of repeating a page.
- Match the active tool catalog. When raw GET tools are disabled, omit their
  skill from both listings and reject direct manifest and resource reads.
- List entrypoints as ordinary resources for clients without Skills support.
  References remain individually readable. Directory reads are optional and are
  not advertised. Existing athlete resources keep their contracts and scope.
- The host controls skill activation, integrity verification and consent. Serving
  instructions does not grant permission to mutate a calendar.

## Consequences

Both transports share the same catalog without deployment configuration or new
dependencies. Content changes require rebuilding the server. Legacy clients can
read resources but are not claimed to support remote skill activation.

## Sources

- [Skills extension, beta](https://skills.extensions.modelcontextprotocol.io/specification/beta/skills)
- [Agent Skills format](https://agentskills.io/specification)
- [rmcp 3.13.0 ServerHandler](https://docs.rs/rmcp/3.13.0/rmcp/handler/server/trait.ServerHandler.html)
