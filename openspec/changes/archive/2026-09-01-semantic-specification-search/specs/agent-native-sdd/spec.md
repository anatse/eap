## ADDED Requirements

### Requirement: An agent can find OpenSpec requirements by meaning
<!-- id: REQ-AGENT-SDD-006 -->
The platform MUST expose semantic retrieval over the current projected
OpenSpec requirements while retaining the stable requirement key and the
source revision from which the requirement was indexed.

#### Scenario: Semantic requirement search returns traceable context
- **WHEN** an authorized agent searches for a natural-language description of
  required behavior
- **THEN** the result contains the capability key, stable requirement key,
  requirement text and vector distance
- **AND** it contains the source SHA of the current OpenSpec projection
<!-- verify: context=ci/spec-requirement-search; command=cargo test --locked -p server -->

#### Scenario: Semantic requirement search respects repository ACLs
- **WHEN** an agent lacks read access to the repository containing the
  OpenSpec projection
- **THEN** the semantic requirement search is rejected before vector
  retrieval
