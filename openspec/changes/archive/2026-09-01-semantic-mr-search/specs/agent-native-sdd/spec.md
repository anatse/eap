## ADDED Requirements

### Requirement: An agent can find Merge Requests by meaning
<!-- id: REQ-AGENT-SDD-005 -->
The platform MUST expose semantic retrieval over a repository's Merge Request
title and description while retaining the embedding model and the source
branch revision captured for each result.

#### Scenario: Semantic MR search returns review context
- **WHEN** an authorized agent searches for a natural-language description of
  a change or review context
- **THEN** the result contains the Merge Request id, title, description and
  vector distance
- **AND** it contains the indexed source branch SHA when that branch revision
  was available

#### Scenario: Semantic MR search respects repository ACLs
- **WHEN** an agent lacks read access to the target repository
- **THEN** the semantic Merge Request search is rejected before vector
  retrieval
