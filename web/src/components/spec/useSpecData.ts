import { useCallback, useEffect, useRef, useState } from "react";
import { type AgentActivityEntry, type SpecChangeInfo, type SpecChangeSummaryInfo, getSpecChange, getSpecChangeVerdicts, getSpecChanges, listAgentActivity } from "@/api";

export interface SpecChanges {
  /// `null` while loading.
  changes: SpecChangeSummaryInfo[] | null;
  agentActivity: AgentActivityEntry[];
  error: string | null;
}

/// The System's change history, loaded once for the whole page: the navigator,
/// the breadcrumbs and the overview list all read the same array.
export function useSpecChanges(systemId: string | null, lineRef?: string | null, sourceSha?: string | null): SpecChanges {
  const [state, setState] = useState<SpecChanges>({ changes: null, agentActivity: [], error: null });

  useEffect(() => {
    if (!systemId) {
      setState({ changes: [], agentActivity: [], error: null });
      return;
    }
    let cancelled = false;
    setState({ changes: null, agentActivity: [], error: null });
    void (async () => {
      try {
        const result = await getSpecChanges(systemId, lineRef, sourceSha);
        if (cancelled) return;
        setState({ changes: result, agentActivity: [], error: null });

        // A System change is authored in its SPEC repository. Fetching the
        // activity from that repository lets the UI connect a change to real
        // MCP actions while preserving ACLs: a 403 simply means the caller
        // can read the System projection but not the SPEC repo's activity.
        const sourceRepoId = result[0]?.source_repo_id;
        if (sourceRepoId && !lineRef) {
          try {
            const activity = await listAgentActivity(sourceRepoId);
            if (!cancelled) setState((prev) => ({ ...prev, agentActivity: activity }));
          } catch {
            // Non-fatal: the change list itself is already shown.
          }
        }
      } catch (e) {
        if (!cancelled) setState({ changes: null, agentActivity: [], error: String(e) });
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [systemId, lineRef, sourceSha]);

  return state;
}

export interface ChangeDetails {
  details: ReadonlyMap<string, SpecChangeInfo>;
  /// Loads a change's detail once; later calls for the same slug are no-ops.
  load: (slug: string) => void;
  errors: ReadonlyMap<string, string>;
}

/// Lazy per-change detail cache (the owner remounts it per System, so no reset) shared by the navigator (which derives a
/// change's artifacts from it) and the content pane.
export function useChangeDetails(systemId: string | null, lineRef?: string | null, sourceSha?: string | null): ChangeDetails {
  const [details, setDetails] = useState<ReadonlyMap<string, SpecChangeInfo>>(new Map());
  const [errors, setErrors] = useState<ReadonlyMap<string, string>>(new Map());
  const requested = useRef(new Set<string>());

  const load = useCallback(
    (slug: string) => {
      if (!systemId || requested.current.has(slug)) return;
      requested.current.add(slug);
      void getSpecChange(systemId, slug, lineRef, sourceSha)
        .then((detail) => setDetails((prev) => new Map(prev).set(slug, detail)))
        .catch((e) => setErrors((prev) => new Map(prev).set(slug, String(e))));
    },
    [systemId, lineRef, sourceSha]
  );

  return { details, load, errors };
}

export type VerdictState =
  | { state: "loading" }
  /// The server could not answer (an older server without the batch answer, a rights refusal): red and green are not guessed.
  | { state: "unavailable" }
  | { state: "ready"; byNumber: ReadonlyMap<string, "green" | "red" | "none"> };

/// The verdict of every task of one change, read once from the platform's check records (design D6).
export function useTaskVerdicts(systemId: string | null, slug: string, enabled: boolean): VerdictState {
  const [state, setState] = useState<VerdictState>({ state: "loading" });
  useEffect(() => {
    if (!enabled || !systemId) return;
    let cancelled = false;
    setState({ state: "loading" });
    void getSpecChangeVerdicts(systemId, slug)
      .then((result) => {
        if (cancelled) return;
        const byNumber = new Map<string, "green" | "red" | "none">();
        for (const task of result.tasks) if (task.number) byNumber.set(task.number, task.verdict);
        setState({ state: "ready", byNumber });
      })
      .catch(() => {
        if (!cancelled) setState({ state: "unavailable" });
      });
    return () => {
      cancelled = true;
    };
  }, [systemId, slug, enabled]);
  return state;
}
