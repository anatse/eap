import { useEffect, useState } from "react";
import { getCodingAdmission, getDeploymentVerification, getProposeAdmission, listCatalog } from "@/api";
import { ROLES, type RoleStatus, buildGraph, roleStatus } from "./catalogGraph";

/**
 * Whether each agent role of an organization is served, read the way the
 * Models page's role cards read it -- for the places that only summarize
 * it (the organization's overview, the organization list). `null` while
 * loading; an empty catalog gives three `none` roles, a failed read gives
 * `error`, never a made-up answer.
 */
export function useRoleStatuses(orgId: string | null): { roles: RoleStatus[] | null; empty: boolean; error: boolean } {
  const [state, setState] = useState<{ roles: RoleStatus[] | null; empty: boolean; error: boolean }>({ roles: null, empty: false, error: false });
  useEffect(() => {
    if (!orgId) return;
    let cancelled = false;
    setState({ roles: null, empty: false, error: false });
    void (async () => {
      try {
        const entities = await listCatalog(orgId);
        const deployments = entities.filter((e) => e.kind === "deployment" && e.body.deleted !== true);
        const read = async <T,>(f: (id: string) => Promise<T>) =>
          new Map(await Promise.all(deployments.map(async (d) => [d.id, await f(d.id).catch(() => null)] as const)));
        const [verifications, propose, coding] = await Promise.all([read(getDeploymentVerification), read(getProposeAdmission), read(getCodingAdmission)]);
        const graph = buildGraph(entities);
        const checks = {
          ready: (d: { id: string }) => {
            const v = verifications.get(d.id);
            return !!v && (v.ok || !!v.accepted_by);
          },
          admitted: (d: { id: string }, role: "propose" | "coding") => (role === "coding" ? coding : propose).get(d.id)?.admitted === true,
        };
        if (!cancelled) setState({ roles: ROLES.map((role) => roleStatus(graph, role, checks)), empty: graph.of("runtime").length === 0, error: false });
      } catch {
        if (!cancelled) setState({ roles: null, empty: false, error: true });
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [orgId]);
  return state;
}
