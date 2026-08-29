# Live workspace status

## Why

After a System change is adopted, an agent needs to know whether each
implementation repository still matches the immutable snapshot before it
starts editing or coordinating validation.

## What changes

Expose a read-only MCP view that resolves each readable repository's current
default-branch tip and compares it with the change snapshot. The result keeps
the repository lifecycle row and reports divergence explicitly.
