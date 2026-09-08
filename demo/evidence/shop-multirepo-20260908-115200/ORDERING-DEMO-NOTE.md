# Stacked, cross-repo merge ordering — deliberately left half-open

Requested explicitly: stacked MRs across *different* repositories, left in a
state where it's visible that they can only be merged in a specific order.

This run of `demo/scenario_shop_multirepo.sh` was stopped right after the
dependent (stacked) merge requests were opened, before the base set merges —
the base and dependent change sets are both still `open`. Unlike a fully
completed run (which telescopes the dependent MRs onto real trunk and merges
everything), this one leaves the actual ordering constraint visible and live.

## What to look at

System: `a30a7d05-b142-49c5-b856-fe6ab2dcc8b5`

| Repo | Base MR (open) | Dependent MR (open, stacked) |
|---|---|---|
| shop-catalog-service | `1fce0701-cc2b-4ebd-9caa-d07084bcb07c` | `f3497c3c-4a05-4369-a397-4fa0bffa0584` |
| shop-order-service | `b2bdd40b-7853-4290-85ef-1986ca91c3e2` | `4efb855c-7779-4594-a64a-7f77412cdffa` |
| shop-notification-service | `70b993fa-095b-4da2-b775-c23f2624c459` | `39310afa-e1fb-4222-8f8e-96037229a4bf` |

Open a dependent MR in the browser, e.g.
`https://localhost:5173/repos/92568345-e88c-4093-b190-c5bcc47a68d2/merge-requests/f3497c3c-4a05-4369-a397-4fa0bffa0584`.

The REST detail (`GET /repos/{repo}/merge-requests/{mr}`) shows the mechanism
directly:

- `stacked_on_mr_id` names the base MR in the *same* repo.
- `target_branch` is the base MR's own `source_branch`
  (`agent/shop/add-correlation-id/shop-base-...`), **not** `main` — merging
  the dependent MR right now would land its commit on the base's own feature
  branch, not the real trunk.
- `mergeability.blocked_by_base` explicitly names the still-open base MR
  (`{"merge_request_id": "...", "status": "open"}`) — a first-class,
  queryable "merge this one first" signal, not something inferred from
  branch names.

Merging the base MR (`POST /systems/{system}/spec/changes/add-correlation-id/workspaces/{workspace}/merge`,
or the coordinated-merge button in the UI) auto-retargets all three
dependent MRs onto real `main` in one hop each — see the *other*, fully
completed runs in this directory (`shop-multirepo-20260906-194813` etc.) for
that telescoping step proven live, and `demo/scenario_shop_multirepo.sh`
itself for the full, uninterrupted lifecycle.
