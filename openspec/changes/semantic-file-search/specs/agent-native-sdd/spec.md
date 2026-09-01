## ADDED Requirements

### Requirement: An agent can find current files by meaning
<!-- id: REQ-AGENT-SDD-004 -->
The platform MUST expose semantic retrieval over the current text files of a
repository while retaining the exact indexed blob identity and embedding model.

#### Scenario: Semantic file search returns an inspectable source
- **WHEN** an authorized agent searches for a natural-language description of
  behavior in a repository
- **THEN** the result contains the file path, indexed blob oid and vector distance
- **AND** the agent can fetch the same blob version using the returned identity

#### Scenario: Semantic file search respects repository ACLs
- **WHEN** an agent lacks read access to a repository
- **THEN** the semantic file search is rejected before vector retrieval
