import { useEffect, useState } from "react";
import { AlertCircle, Server } from "lucide-react";
import { useTranslation } from "react-i18next";
import { listClusterNodes, type ClusterNode } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

/// UI-6: `GET /cluster/nodes` (real since P3-4) only ever reports nodes
/// whose heartbeat is still fresh (`cluster_membership.rs`'s own
/// `STALE_AFTER`, 15s at 5s heartbeats) -- polled on the same cadence so
/// a node going stale disappears from this view within a few real
/// seconds of it actually happening, not just on a manual refresh.
const POLL_INTERVAL_MS = 5000;

export function ClusterPage() {
  const { t, i18n } = useTranslation();
  const [nodes, setNodes] = useState<ClusterNode[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    function load() {
      listClusterNodes()
        .then((result) => {
          if (!cancelled) {
            setNodes(result);
            setError(null);
          }
        })
        .catch((e: unknown) => {
          if (!cancelled) setError(String(e));
        });
    }
    load();
    const timer = setInterval(load, POLL_INTERVAL_MS);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, []);

  return (
    <div className="mx-auto max-w-2xl px-4 py-8">
      <h1 className="mb-4 font-heading text-lg font-medium">{t("cluster_page.title")}</h1>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {nodes === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-12 w-full rounded-lg" />
          ))}
        </div>
      )}

      {nodes && (
        <Card className="p-0">
          <ul className="divide-y">
            {nodes.map((node) => (
              <li key={node.node_id} className="flex items-center gap-3 px-4 py-3">
                <Server className="size-4 shrink-0 text-muted-foreground" />
                <div className="min-w-0 flex-1">
                  <p className="truncate font-mono text-sm">{node.node_id}</p>
                  <p className="mt-0.5 text-xs text-muted-foreground">{t("cluster_page.joined", { date: new Date(node.joined_at).toLocaleString(i18n.language) })}</p>
                </div>
                <Badge variant="outline" className="shrink-0 gap-1.5 text-green-700">
                  <span className="size-1.5 rounded-full bg-green-600" />
                  {t("cluster_page.live_heartbeat", { time: new Date(node.last_heartbeat_at).toLocaleTimeString(i18n.language) })}
                </Badge>
              </li>
            ))}
            {nodes.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("cluster_page.no_live_nodes")}</li>}
          </ul>
        </Card>
      )}
    </div>
  );
}
