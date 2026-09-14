import { useEffect, useState } from "react";
import { AlertCircle, CheckCircle2, Clock, RotateCw, XCircle } from "lucide-react";
import { listWebhookDeliveries, redeliverWebhookDelivery, type WebhookDeliveryInfo } from "@/api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";

/// UI-12/UI-13: one webhook's delivery log, expanded in place under its
/// row -- the same `border-t bg-muted/20` inset-panel shape
/// `BranchProtectionPanel` already established for `OrgReposPanel`'s
/// per-row expansion. Each row's own "Redeliver" button (`NF-13`'s
/// `POST .../deliveries/{id}/redeliver`) updates that same row in place
/// from the real response the manual redelivery gets back, rather than
/// re-fetching the whole list.
export function WebhookDeliveriesPanel({ repoId, webhookId }: { repoId: string; webhookId: string }) {
  const [deliveries, setDeliveries] = useState<WebhookDeliveryInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [redelivering, setRedelivering] = useState<string | null>(null);

  useEffect(() => {
    listWebhookDeliveries(repoId, webhookId)
      .then(setDeliveries)
      .catch((e: unknown) => setError(String(e)));
  }, [repoId, webhookId]);

  async function redeliver(deliveryId: string) {
    setError(null);
    setRedelivering(deliveryId);
    try {
      const updated = await redeliverWebhookDelivery(repoId, webhookId, deliveryId);
      setDeliveries((rows) => rows?.map((r) => (r.id === deliveryId ? updated : r)) ?? rows);
    } catch (e) {
      setError(String(e));
    } finally {
      setRedelivering(null);
    }
  }

  return (
    <div className="border-t bg-muted/20 px-4 py-3">
      {error && (
        <Alert variant="destructive" className="mb-2">
          <AlertCircle />
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {deliveries === null && !error && <Skeleton className="h-16 w-full" />}

      {deliveries && (
        <ul className="divide-y rounded-lg border bg-background">
          {deliveries.map((d) => (
            <li key={d.id} className="flex flex-wrap items-center gap-2 px-3 py-2 text-sm">
              <span className="min-w-0 flex-1 truncate font-mono text-xs">
                {d.event_type === "task_status_changed"
                  ? `${d.payload.old_status} → ${d.payload.new_status}`
                  : `${d.payload.ref} ${shortOid(d.payload.old)}…${shortOid(d.payload.new)}`}
              </span>
              <DeliveryStatusBadge delivery={d} />
              <span className="text-xs text-muted-foreground">{d.attempt_count} attempt(s)</span>
              <span className="text-xs text-muted-foreground">{new Date(d.delivered_at ?? d.created_at).toLocaleString()}</span>
              {/* agent-task-orchestration task 3.1: redelivery works for
                  any event type now that the real payload is stored --
                  except a row whose payload predates that (backfilled,
                  marked `_reconstructed`), which the server still
                  refuses for the same reason it always refused every
                  task_status_changed row: a partial payload is worse
                  than an honest 400. */}
              {!d.payload._reconstructed && (
                <Button variant="ghost" size="sm" title="Redeliver" disabled={redelivering === d.id} onClick={() => void redeliver(d.id)}>
                  <RotateCw className="size-3.5" />
                </Button>
              )}
            </li>
          ))}
          {deliveries.length === 0 && <li className="px-3 py-3 text-center text-xs text-muted-foreground">No deliveries yet for this webhook.</li>}
        </ul>
      )}
    </div>
  );
}

function shortOid(oid: string | undefined): string {
  return oid?.slice(0, 7) ?? "";
}

/// NF-13 landed `response_status`/`response_body` on the same delivery
/// row this panel already reads -- surfaced here as the real receiver
/// status code (colored by 2xx/4xx/5xx) plus, on failure, whichever of
/// `response_body`/`last_error` is present, truncated with the full text
/// on hover -- the same `SyncStatusBadge` truncate-with-`title` shape
/// `RepoMirrorsPage` already uses for an equally unbounded operator
/// string.
function DeliveryStatusBadge({ delivery }: { delivery: WebhookDeliveryInfo }) {
  const detail = delivery.response_body || delivery.last_error;
  if (delivery.status === "delivered") {
    return (
      <Badge variant="outline" className="gap-1 text-green-700">
        <CheckCircle2 className="size-3.5" />
        {delivery.response_status ?? "delivered"}
      </Badge>
    );
  }
  if (delivery.status === "dead_lettered") {
    return (
      <Badge variant="outline" title={detail} className="max-w-60 gap-1 text-ellipsis text-red-700">
        <XCircle className="size-3.5 shrink-0" />
        <span className="truncate">{delivery.response_status ?? "dead-lettered"}</span>
      </Badge>
    );
  }
  return (
    <Badge variant="outline" className="gap-1">
      <Clock className="size-3.5" />
      pending
    </Badge>
  );
}
