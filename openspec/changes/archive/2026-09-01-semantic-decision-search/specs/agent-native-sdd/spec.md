## ADDED Requirements

### Requirement: An agent can find decision rationale by meaning
<!-- id: REQ-AGENT-SDD-008 -->
The platform MUST expose semantic retrieval over ADR-like decision records
while retaining their author kind and links to the commit or Merge Request
that motivated the decision.

#### Scenario: Semantic decision search returns rationale links
- **WHEN** an authorized agent searches for a natural-language description of
  a design trade-off or rationale
- **THEN** the result contains the decision title, body and vector distance
- **AND** it contains the source commit or Merge Request link when present
- **AND** it retains whether the decision was recorded by a human or an agent

#### Scenario: Semantic decision search respects repository ACLs
- **WHEN** an agent lacks read access to the repository containing a decision
- **THEN** the semantic decision search is rejected before vector retrieval
