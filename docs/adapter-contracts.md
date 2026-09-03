# Adapter contracts

The `adapter-contracts` crate defines vendor-neutral boundaries between the platform and external Git providers or agent harnesses. Concrete integrations translate their provider-specific identifiers, repository/change representations, and execution states into these contracts.

The platform remains the authority for Agent Run lifecycle, grants, and provenance. Adapters expose external facts and control operations; they do not replace platform-owned authorization or lifecycle records.

Provider credentials, pushing changes, and review mutation are intentionally outside this task. Those capabilities require separate policy and audit decisions before they become adapter operations.
