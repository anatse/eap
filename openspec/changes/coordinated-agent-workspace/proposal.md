# Coordinated agent workspace

## Why

An agent working on one System-level change needs one durable identity for the
set of repository branches it is coordinating. A database row must not claim
success when one independent Git repository failed to create its branch.

## What changes

Add a typed MCP operation that creates or resumes a workspace from immutable
change snapshots, records one branch result per implementation repository, and
returns `READY`, `PARTIAL`, or `FAILED` instead of hiding partial success.
