## ADDED Requirements

### Requirement: An agent can find architecture elements by meaning
<!-- id: REQ-AGENT-SDD-007 -->
The platform MUST expose semantic retrieval over the current projected
architecture model while retaining the author-controlled stable element ID,
element kind and source revision from which the element was indexed.

#### Scenario: Semantic architecture search returns a traceable boundary
- **WHEN** an authorized agent searches for a natural-language description of
  an architectural boundary or component
- **THEN** the result contains the element name, kind and vector distance
- **AND** it contains the stable element ID and source SHA of the current
  architecture projection

#### Scenario: Semantic architecture search respects repository ACLs
- **WHEN** an agent lacks read access to the repository containing the
  architecture model
- **THEN** the semantic architecture search is rejected before vector
  retrieval
