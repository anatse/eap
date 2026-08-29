# List adopted change tasks by repository

## Why

An agent coordinator can currently read a change and adopt tasks, but it must
make one queue request per repository to understand overall execution. A
single traceability-aware read makes multi-repository orchestration practical.

## What changes

- Add the MCP `list_change_tasks` read tool.
- Group adopted queue tasks by their `repository_change` row.
- Re-apply repository read ACLs before returning each group.
