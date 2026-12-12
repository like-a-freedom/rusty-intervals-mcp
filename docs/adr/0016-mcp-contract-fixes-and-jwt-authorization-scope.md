# ADR-0016: MCP contract fixes and JWT authorization scope

Status: Accepted. Date: 2026-12-12. Amends [ADR-0014](0014-native-rmcp-and-mcp-spec-alignment.md).

## Decision

- Publish parameterized activity streams only through `resources/templates/list`.
  `resources/list` contains concrete profile and skill URIs. Existing expanded
  stream URIs remain readable; the public Rust descriptor helper is retained.
- Serialize the whole profile resource as JSON, preserving arbitrary strings.
- Return `-32602` for unknown tool names and unsupported list cursors, including
  an empty cursor. Catalogs fit one page and never issue continuation tokens.
- Keep the existing API-key-to-JWT exchange. HTTP OAuth conformance is a SHOULD
  in MCP 2026-07-28; this project explicitly accepts the interoperability limit.
  No trusted external issuer or athlete-credential mapping is configured, and
  operating a new authorization server would exceed this server's scope.
  Clients must supply a bearer JWT; automatic OAuth-only clients are unsupported.
  Do not advertise OAuth metadata or endpoints without a working OAuth flow.

## Consequences

The discovery and error changes require a major release under `RELEASING.md`.
Clients must discover activity streams as templates and handle `-32602` for an
unknown tool or invalid cursor. Tool arguments, expanded resource reads, JWT
issuance, credential isolation and durable replay ownership remain unchanged.
OAuth remains an explicit limitation, not a claim of full authorization-profile
conformance. Revisit when a concrete OAuth deployment and identity mapping exist.

## Verification

Test public MCP reads, discovery and error responses through native rmcp. Cover
escaped profile strings, template-only stream discovery, arbitrary and empty
cursors, and unknown tool names. Preserve modern and legacy transport coverage.

## Sources

- [Resources](https://modelcontextprotocol.io/specification/2026-07-28/server/resources)
- [Tool errors](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#error-handling)
- [Pagination](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/pagination)
- [Authorization scope](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization#protocol-requirements)
