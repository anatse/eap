-- REQ-MAR-019: a grant that is not tied to an Agent Run pins external MCP
-- connections by connection id, catalog version and tool names. Stored next
-- to the other scope columns; NULL keeps every pre-existing token at its old
-- "no restriction on this axis" behavior.
ALTER TABLE personal_access_token ADD COLUMN scope_mcp_connections JSONB;
