import { useEffect, useState } from "react";
import { AlertCircle } from "lucide-react";
import { listPslcWorkItems, type PslcWorkItem } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

/// AI-PSLC demo task 2.1: one card per accepted signal, showing the source and
/// live/replay mode, the bound stand object/show/regulation and the attempts.
export function PslcWorkItemsPage() {
  const [items, setItems] = useState<PslcWorkItem[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    listPslcWorkItems()
      .then(setItems)
      .catch((e) => setError(String(e)));
  }, []);

  return (
    <main className="mx-auto flex w-full max-w-3xl flex-col gap-4 p-6">
      <div>
        <h1 className="font-heading text-xl font-semibold">AI-PSLC work items</h1>
        <p className="text-sm text-muted-foreground">Accepted signals bound to a stand object, current show and regulation revision.</p>
      </div>
      {error && (
        <Alert variant="destructive">
          <AlertCircle />
          <AlertTitle>Could not load work items</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}
      {items === null && !error && (
        <div className="flex flex-col gap-3">
          <Skeleton className="h-28 w-full" />
          <Skeleton className="h-28 w-full" />
        </div>
      )}
      {items && items.length === 0 && <p className="text-sm text-muted-foreground">No work items yet.</p>}
      {items?.map((item) => (
        <Card key={item.id} data-testid="pslc-work-item-card">
          <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2">
            <CardTitle className="font-mono text-sm">{item.id}</CardTitle>
            <div className="flex items-center gap-2">
              <Badge data-testid="pslc-work-item-source">{item.source_name}</Badge>
              <Badge variant={item.mode === "replay" ? "outline" : "secondary"} data-testid="pslc-work-item-mode">
                {item.mode}
              </Badge>
              <Badge variant={item.status === "bound" ? "default" : "destructive"}>{item.status}</Badge>
            </div>
          </CardHeader>
          <CardContent className="grid gap-1 text-sm">
            <div>Class: {item.event_class} · Object: {item.object_id} · Environment: {item.environment}</div>
            <div>Show: {item.show_id} · Build: {item.build_id} · Stand: {item.stand_id}</div>
            <div>Origin: {item.origin_ref} · External key: {item.external_event_id}</div>
            {item.regulation_key && (
              <div>
                Regulation: {item.regulation_key} v{item.regulation_version ?? "?"}
              </div>
            )}
            <div>
              Attempts: {item.attempts.length} (initial: {item.initial_attempt_id ?? "none"})
            </div>
            {item.exclusion_reason && <div className="text-destructive">Excluded: {item.exclusion_reason}</div>}
          </CardContent>
        </Card>
      ))}
    </main>
  );
}
