import { AlertTriangle, FileWarning, ScrollText } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useSearchParams } from "react-router";
import type { SpecFindingInfo, SpecInfo } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Card } from "@/components/ui/card";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";
import { shortSha } from "./format";

/// Client incident: five implementation repositories inside one System each
/// still carried their own `openspec/specs/`, and the page showed that tree
/// as if it were the System's. `REQ-AGENT-SDD-021` says the System's SPEC
/// repository answers instead; this banner is the part a person needs --
/// whose tree is on screen, and what happens to the local one.
export function ProjectionSourceBanner({ spec }: { spec: SpecInfo }) {
  // Optional/absent on a server from before this field existed; by then the
  // projection really was the repository's own.
  if ((spec.resolution ?? "own") === "own") return null;
  return <NonOwnProjectionBanner spec={spec} />;
}

function NonOwnProjectionBanner({ spec }: { spec: SpecInfo }) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const sourceRepoId = spec.source_repo_id ?? "";
  const sourceRepoName = useRepoDisplayName(sourceRepoId);
  const showsSystem = spec.resolution === "system";

  return (
    <Alert data-testid="spec-projection-source">
      <ScrollText />
      <AlertTitle>{showsSystem ? t("repo_spec_page.system_spec_title") : t("repo_spec_page.system_spec_missing_title")}</AlertTitle>
      <AlertDescription>
        <p>
          {showsSystem
            ? t(spec.requested_repo_has_own_projection ? "repo_spec_page.system_spec_desc_with_own" : "repo_spec_page.system_spec_desc", { repo: sourceRepoName })
            : t("repo_spec_page.system_spec_missing_desc")}
        </p>
        {showsSystem && sourceRepoId && (
          <Link className="text-primary hover:underline" to={{ pathname: `/repos/${sourceRepoId}/spec`, search: searchParams.toString() }}>
            {t("repo_spec_page.system_spec_open_source")}
          </Link>
        )}
      </AlertDescription>
    </Alert>
  );
}

/// Task 9a-8 follow-up (user-reported, 2026-09-08): an external agent hit
/// this exact empty state via MCP and had no way to tell what a spec even
/// is, let alone how to add one -- the "not-found" state used to be a bare
/// two-line message. These two layouts mirror `apps/server/src/spec_import.rs`'s
/// own `SPECS_DIR_PATH`/`CHANGES_DIR_PATH` conventions and its "## ADDED
/// Requirements" delta format exactly, not an invented simplification.
const SPEC_LAYOUT_EXAMPLE = `openspec/specs/<capability>/spec.md

## Purpose
<why this capability exists>

## Requirements

### Requirement: <name>
<!-- id: REQ-<CAP>-001 -->
The system MUST ...

#### Scenario: <name>
- **WHEN** ...
- **THEN** ...`;

const SPEC_CHANGE_LAYOUT_EXAMPLE = `openspec/changes/<slug>/
  proposal.md                        # why this change
  tasks.md                           # implementation checklist
  specs/<capability>/spec.md         # delta only:

## ADDED Requirements

### Requirement: <name>
<!-- id: REQ-<CAP>-002 -->
...`;

export function NoSpecsGuide() {
  const { t } = useTranslation();
  return (
    <Card className="flex flex-col gap-5 px-4 py-8 sm:px-8">
      <div className="flex flex-col items-center gap-2 text-center">
        <ScrollText className="size-8 text-muted-foreground" />
        <p className="text-sm font-medium">{t("repo_spec_page.no_specs_title")}</p>
        <p className="max-w-sm text-sm text-muted-foreground">
          {t("repo_spec_page.no_specs_desc_prefix")} <code className="font-mono">openspec/specs/</code> {t("repo_spec_page.no_specs_desc_suffix")}
        </p>
      </div>

      <div className="flex flex-col gap-4 border-t pt-4 text-left text-sm">
        <div>
          <p className="font-medium">{t("repo_spec_page.no_specs_howto_title")}</p>
          <p className="mt-1 text-muted-foreground">{t("repo_spec_page.no_specs_howto_desc")}</p>
          <pre className="mt-2 overflow-x-auto rounded bg-muted/50 p-3 font-mono text-[11px] leading-relaxed">{SPEC_LAYOUT_EXAMPLE}</pre>
        </div>

        <div>
          <p className="font-medium">{t("repo_spec_page.no_specs_change_title")}</p>
          <p className="mt-1 text-muted-foreground">{t("repo_spec_page.no_specs_change_desc")}</p>
          <pre className="mt-2 overflow-x-auto rounded bg-muted/50 p-3 font-mono text-[11px] leading-relaxed">{SPEC_CHANGE_LAYOUT_EXAMPLE}</pre>
        </div>

        <div>
          <p className="font-medium">{t("repo_spec_page.no_specs_mcp_title")}</p>
          <p className="mt-1 text-muted-foreground">
            {t("repo_spec_page.no_specs_mcp_desc_prefix")} <code className="font-mono">ensure_system_for_repository</code>{" "}
            {t("repo_spec_page.no_specs_mcp_desc_mid")} <code className="font-mono">propose_file_change</code>{" "}
            {t("repo_spec_page.no_specs_mcp_desc_suffix")}
          </p>
        </div>
      </div>
    </Card>
  );
}

/// The health banner is the whole point of showing `parse_error` at all
/// (task brief §2): a broken push records the error *and* keeps serving
/// the last good projection, so both the failure and the fact that
/// something older is still on screen must be visible together, not
/// either alone.
export function HealthBanner({ spec }: { spec: SpecInfo }) {
  const { t } = useTranslation();
  const sourceIsGood = spec.parse_error === null;

  return (
    <div className="flex flex-col gap-3">
      {spec.parse_error && (
        <Alert variant="destructive">
          <AlertTriangle />
          <AlertTitle>{t("repo_spec_page.parse_error_title")}</AlertTitle>
          <AlertDescription>
            <p>
              {spec.last_good_sha
                ? t("repo_spec_page.parse_error_desc_with_last_good", { sha: shortSha(spec.last_good_sha) })
                : t("repo_spec_page.parse_error_desc_never_parsed")}
            </p>
            <pre className="mt-1 overflow-x-auto rounded bg-destructive/10 p-2 text-xs">{spec.parse_error}</pre>
          </AlertDescription>
        </Alert>
      )}

      {/* User-reported (2026-09-10): system_id/scope are a snapshot from the
          last push, not a live join -- a repository re-registered to a
          different System with no push since reads real content here with
          no error and no "no spec" state, silently associated with a
          System it may no longer belong to. This is the visible warning
          that state used to have none. */}
      {spec.system_registration_out_of_date && (
        <Alert className="border-amber-500/60 bg-amber-500/5">
          <AlertTriangle className="text-amber-600" />
          <AlertTitle>{t("repo_spec_page.stale_system_title")}</AlertTitle>
          <AlertDescription>{t("repo_spec_page.stale_system_desc")}</AlertDescription>
        </Alert>
      )}

      <div className="flex flex-wrap items-center gap-x-5 gap-y-1.5 px-1 text-xs text-muted-foreground">
        <div className="flex items-center gap-1.5">
          <span>{t("repo_spec_page.source_sha")}</span>
          <span className="font-mono text-foreground" title={spec.source_sha}>
            {shortSha(spec.source_sha)}
          </span>
          {sourceIsGood ? (
            <Badge variant="outline" className="text-[10px]">
              {t("repo_spec_page.up_to_date")}
            </Badge>
          ) : (
            <Badge variant="destructive" className="text-[10px]">
              {t("repo_spec_page.failed_to_parse")}
            </Badge>
          )}
        </div>
        {!sourceIsGood && (
          <div className="flex items-center gap-1.5">
            <span>{t("repo_spec_page.last_good_sha")}</span>
            {spec.last_good_sha ? (
              <>
                <span className="font-mono text-foreground" title={spec.last_good_sha}>
                  {shortSha(spec.last_good_sha)}
                </span>
                <Badge variant="secondary" className="text-[10px]">
                  {t("repo_spec_page.currently_displayed")}
                </Badge>
              </>
            ) : (
              <span className="italic">{t("repo_spec_page.never_parsed")}</span>
            )}
          </div>
        )}
        <div className="flex items-center gap-1.5">
          <span>{t("repo_spec_page.scope")}</span>
          <Badge variant="outline" className="text-[10px]">
            {spec.scope === "SYSTEM" ? t("repo_spec_page.scope_system") : t("repo_spec_page.scope_repository")}
          </Badge>
        </div>
      </div>
    </div>
  );
}

export function FindingsSection({ findings }: { findings: SpecFindingInfo[] }) {
  const { t } = useTranslation();
  if (findings.length === 0) return null;

  const kindLabel: Record<SpecFindingInfo["kind"], string> = {
    missing_id: t("repo_spec_page.findings.kind_missing_id"),
    misplaced_id: t("repo_spec_page.findings.kind_misplaced_id"),
    malformed_id: t("repo_spec_page.findings.kind_malformed_id"),
  };

  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center gap-1.5 text-sm font-medium">
        <FileWarning className="size-4 text-muted-foreground" />
        {t("repo_spec_page.findings.title", { count: findings.length })}
      </div>
      <Card className="p-4">
        <ul className="flex flex-col gap-2">
          {findings.map((finding, i) => (
            <li key={i} className="flex flex-wrap items-start gap-1.5 border-b pb-2 text-xs last:border-b-0 last:pb-0">
              <Badge variant="secondary" className="text-[10px]">
                {kindLabel[finding.kind]}
              </Badge>
              {finding.requirement && <span className="font-mono text-muted-foreground">{finding.requirement}</span>}
              <span>{finding.detail}</span>
            </li>
          ))}
        </ul>
      </Card>
    </div>
  );
}
