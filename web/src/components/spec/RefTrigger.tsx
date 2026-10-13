import type { ReactNode } from "react";
import { HoverCard } from "radix-ui";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import { Badge } from "@/components/ui/badge";
import { type InspectTarget, type RefCard, formatInspect, searchWithInspect } from "./inspector";
import { RequirementStatusBadge, TaskStatusBadge } from "./StatusBadges";
import { searchWithItem } from "./specNav";

/// An identifier of a requirement or a task that opens the inspector on click or Enter, and shows a
/// compact card on hover or keyboard focus. The card is made from `card`, which the call site already
/// holds: nothing is requested on hover, so a table of 39 rows makes no requests until one is clicked.
export function RefTrigger({ target, card, children, className = "" }: { target: InspectTarget; card: RefCard; children: ReactNode; className?: string }) {
  const [searchParams, setSearchParams] = useSearchParams();
  return (
    <HoverCard.Root openDelay={200} closeDelay={80}>
      <HoverCard.Trigger asChild>
        <button
          type="button"
          data-inspect-ref={formatInspect(target)}
          onClick={() => setSearchParams(new URLSearchParams(searchWithInspect(searchParams, target).replace(/^\?/, "")))}
          className={`rounded font-mono outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring ${className}`}
        >
          {children}
        </button>
      </HoverCard.Trigger>
      <HoverCard.Portal>
        <HoverCard.Content side="top" align="start" sideOffset={6} className="z-50 w-72 rounded-md border bg-popover p-3 text-sm text-popover-foreground shadow-md">
          <RefCardView card={card} kind={target.kind} />
        </HoverCard.Content>
      </HoverCard.Portal>
    </HoverCard.Root>
  );
}

function RefCardView({ card, kind }: { card: RefCard; kind: InspectTarget["kind"] }) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  return (
    <div className="flex flex-col gap-2">
      <div className="font-mono text-xs">{card.title}</div>
      {kind === "task" ? (
        <div className="flex flex-wrap items-center gap-1.5">
          {card.taskStatus && <TaskStatusBadge status={card.taskStatus} />}
          {card.verdict && card.verdict !== "none" && (
            <Badge variant="outline" className={`text-[10px] ${card.verdict === "red" ? "border-red-300 text-red-700" : "border-emerald-300 text-emerald-700"}`}>
              {card.verdict === "red" ? t("repo_spec_page.task.verdict_red") : t("repo_spec_page.task.verdict_green")}
            </Badge>
          )}
        </div>
      ) : card.standing && card.standing !== "unknown" ? (
        <RequirementStatusBadge status={card.standing} />
      ) : null}
      <div className="text-xs text-muted-foreground">
        {kind === "task"
          ? card.accepted === undefined
            ? t("repo_spec_page.inspector.card_open")
            : card.accepted
              ? t("repo_spec_page.inspector.card_accepted")
              : t("repo_spec_page.inspector.card_not_accepted")
          : card.where?.kind === "capability"
            ? (
              <>
                {t("repo_spec_page.inspector.card_in_capability")}{" "}
                <Link to={{ search: searchWithItem(searchParams, { kind: "capability", key: card.where.key }) }} className="font-mono text-primary hover:underline">
                  {card.where.key}
                </Link>
              </>
            )
            : card.where?.kind === "change"
              ? (
                <>
                  {t("repo_spec_page.inspector.card_in_change")}{" "}
                  <Link to={{ search: searchWithItem(searchParams, { kind: "change", slug: card.where.key }) }} className="font-mono text-primary hover:underline">
                    {card.where.key}
                  </Link>
                </>
              )
              : t("repo_spec_page.inspector.card_open")}
      </div>
    </div>
  );
}
