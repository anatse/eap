import { useEffect, useState } from "react";
import { AlertCircle, Bot, CheckCircle2, Clock, GitBranch, GitPullRequest, Lightbulb, ShieldCheck, User, XCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useLocation, useParams } from "react-router";
import { listAgentActivity, type AgentActivityEntry } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Card } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

/// Phase 7, 7E -- the web UI's own view over `GET /repos/{id}/agent-activity`
/// (`agent_activity.rs`), the same `agent_provenance` rows the MCP tool
/// `list_agent_activity` reads. Found live, 2026-08-16: the whole Agent
/// Gateway (7A-7F) had no web UI surface at all before this page --
/// every real action an AI agent takes against a repository (propose a
/// change, open an MR, record why) was only ever visible through a raw
/// MCP client. This page is that missing visibility, for a human.
export function AgentActivityPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "" } = useParams<{ repoId: string }>();
  const location = useLocation();
  const repoName = (location.state as { repoPath?: string } | null)?.repoPath ?? `${repoId.slice(0, 8)}…`;

  const [entries, setEntries] = useState<AgentActivityEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    listAgentActivity(repoId)
      .then(setEntries)
      .catch((e: unknown) => setError(String(e)));
  }, [repoId]);

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <div className="mb-4">
        <Breadcrumb className="min-w-0">
          <BreadcrumbList>
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to="/">{t("common.repositories")}</Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to={`/repos/${repoId}/tree`} state={{ repoPath: repoName }} className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">
                  {repoName}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbPage>{t("repo_nav.agent_activity")}</BreadcrumbPage>
            </BreadcrumbItem>
          </BreadcrumbList>
        </Breadcrumb>
        <p className="mt-1 text-sm text-muted-foreground">{t("agent_activity_page.description")}</p>
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      {entries === null && !error && (
        <div className="flex flex-col gap-2">
          {[...Array(3)].map((_, i) => (
            <Skeleton key={i} className="h-16 w-full rounded-lg" />
          ))}
        </div>
      )}

      {entries && (
        <Card className="p-0">
          <ul className="divide-y">
            {entries.map((entry, i) => (
              <li key={i} className="flex items-start gap-3 px-4 py-3">
                <ActionIcon action={entry.action} />
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                    <span className="font-mono text-sm">{entry.action}</span>
                    <TokenKindBadge kind={entry.token_kind} />
                    <OutcomeBadge outcome={entry.outcome} />
                  </div>
                  <p className="mt-0.5 truncate font-mono text-xs text-muted-foreground" title={entry.resource_ref}>
                    {entry.resource_ref}
                  </p>
                  <p className="mt-0.5 text-xs text-muted-foreground">
                    {entry.subject} · {new Date(entry.created_at).toLocaleString(i18n.language)}
                  </p>
                </div>
              </li>
            ))}
            {entries.length === 0 && <li className="px-4 py-6 text-center text-sm text-muted-foreground">{t("agent_activity_page.no_activity_yet")}</li>}
          </ul>
        </Card>
      )}
    </div>
  );
}

/// A small, deliberately non-exhaustive map from real MCP tool names to
/// an icon -- unrecognized/future tool names fall back to a generic
/// dot rather than failing to render, since `action` is free text on
/// the backend (`agent_provenance.action`, whatever tool name recorded
/// it), not a closed enum this page can assume it has seen every value of.
function ActionIcon({ action }: { action: string }) {
  const className = "size-4 shrink-0 text-muted-foreground mt-0.5";
  if (action === "propose_file_change") return <GitBranch className={className} />;
  if (action === "open_merge_request") return <GitPullRequest className={className} />;
  if (action === "record_decision") return <Lightbulb className={className} />;
  if (action === "validate_proposed_change") return <ShieldCheck className={className} />;
  return <Bot className={className} />;
}

function TokenKindBadge({ kind }: { kind: string }) {
  return (
    <Badge variant="outline" className="gap-1">
      {kind === "agent" ? <Bot className="size-3" /> : <User className="size-3" />}
      {kind}
    </Badge>
  );
}

/// Only `validate_proposed_change` sets a real outcome today (it knows
/// its own result synchronously, unlike propose_file_change/
/// open_merge_request/record_decision, whose eventual merged/closed/
/// reverted outcome is real, deferred scope) -- "completed" reads as a
/// pass, "timed out"/"job failed"/an "error: ..." string as a real
/// failure. Free text on the backend (`agent_provenance.outcome`, no
/// closed enum on this page's own end either), so an unrecognized
/// future value still renders, just without a color opinion.
function OutcomeBadge({ outcome }: { outcome?: string }) {
  if (!outcome) return null;
  if (outcome === "completed") {
    return (
      <Badge variant="outline" className="gap-1 text-green-700">
        <CheckCircle2 className="size-3" />
        {outcome}
      </Badge>
    );
  }
  if (outcome === "timed out") {
    return (
      <Badge variant="outline" className="gap-1 text-amber-700">
        <Clock className="size-3" />
        {outcome}
      </Badge>
    );
  }
  if (outcome === "job failed" || outcome.startsWith("error:")) {
    return (
      <Badge variant="outline" title={outcome} className="max-w-60 gap-1 text-ellipsis text-red-700">
        <XCircle className="size-3 shrink-0" />
        <span className="truncate">{outcome}</span>
      </Badge>
    );
  }
  return <Badge variant="outline">{outcome}</Badge>;
}
