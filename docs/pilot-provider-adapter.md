# Pilot Git-provider adapter

## Purpose

The pilot needs a small, vendor-neutral, read-only adapter over the company's
existing Git provider. Its job is to return provider facts needed to identify a
repository and inspect one proposed change. The integration layer translates
those facts into platform identities; the adapter does not own platform
authorization, Agent Run lifecycle, or provenance.

## Required contract

A provider implementation MUST support these read operations:

1. **Repository lookup** by a stable provider repository ID, with an optional
   provider-native path (for example, an owner/name pair) as a discovery input.
   The result contains:
   - the stable external repository ID;
   - a clone URL;
   - the default branch name; and
   - a read-only web URL for a human to view the repository.
2. **Change lookup** by stable provider repository ID and stable external change
   ID. A change is the provider's pull-request, merge-request, or equivalent
   review unit. The result contains:
   - the stable external change ID;
   - the full source revision and target revision identifiers;
   - a normalized state: `open`, `closed`, or `merged`; and
   - read-only web URLs for the change and, when the provider supplies them,
     its source and target revisions.

Revision identifiers MUST be immutable commit identifiers, not branch names.
Clone and web URLs are returned as opaque provider values. Web URLs are for
navigation only and MUST NOT imply permission to mutate provider state.

## Stable external-ID mapping

The integration layer owns a durable mapping keyed by:

`(provider instance, resource kind, provider external ID)`

Provider external IDs are stored as opaque strings. The mapping MUST be unique,
stable across renames, and must not use a mutable repository path or change
number by itself when the provider exposes a stronger immutable ID.

For a repository lookup, the integration layer resolves the external repository
ID to the platform `Repository` ID. For a change lookup, it retains the
provider repository/change IDs as integration metadata and associates them with
the platform repository and the platform records that initiated or resulted
from the work. It correlates an `Agent Run` through existing platform-owned
repository, task, change, commit, and provenance links. Provider IDs do not
become lifecycle fields on `Agent Run`, and no provider-specific state is
added to the Agent Run domain model.

## Explicitly outside the pilot adapter

The following remain outside this minimal read-only adapter:

- credential acquisition, storage, refresh, or delegation;
- pushing commits, branches, or tags;
- creating or updating reviews, comments, approvals, or other review state;
- merging or closing changes; and
- receiving, verifying, retrying, or delivering webhooks.

Any later mutation or event-delivery contract requires its own authorization,
policy, audit, and failure-handling design.

## Example configuration

Placeholders are illustrative; no credential belongs in this configuration.

```yaml
provider:
  kind: "<provider-kind>"
  instance: "<provider-instance-name>"
  api_base_url: "<provider-api-base-url>"

repositories:
  - platform_repository_id: "<platform-repository-id>"
    provider_repository_id: "<provider-repository-id>"
```

## Acceptance checklist

- [ ] Repository lookup returns a stable external ID, clone URL, default branch,
      and read-only repository web URL.
- [ ] Change lookup returns a stable external ID, full source and target
      revisions, normalized state, and available read-only web links.
- [ ] External-ID mappings survive repository renames and reject ambiguous
      duplicates within a provider instance and resource kind.
- [ ] The integration layer resolves provider repository IDs to platform
      `Repository` IDs and correlates work through existing provenance links.
- [ ] The `Agent Run` domain model remains vendor-neutral and unchanged.
- [ ] Credentials, push, review mutation, merge, and webhook delivery are absent
      from the adapter surface.
- [ ] The example configuration contains placeholders only and no secret field.
