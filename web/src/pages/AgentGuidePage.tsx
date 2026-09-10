import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { listAgentTools, type AgentToolInfo, type JsonSchemaProperty } from "@/api";

// The prose "why / how / launch plan" for running an agent lives in the
// in-app manual (/docs -> "ИИ-агенты и MCP", §11.4.1 and §11.8). This
// page is the thing the manual can't be: a live, searchable reference of
// every registered MCP tool and its arguments, pulled straight from
// GET /agent-tools (the same `tools/list` the protocol answers) so a new
// or renamed tool shows up here with no edit.

function schemaTypeLabel(prop: JsonSchemaProperty): string {
  if (prop.anyOf && prop.anyOf.length > 0) {
    const parts = prop.anyOf.map(schemaTypeLabel).filter((p) => p && p !== "null");
    return parts.length > 0 ? parts.join(" | ") : "any";
  }
  const type = Array.isArray(prop.type) ? prop.type.filter((x) => x !== "null").join(" | ") : prop.type;
  if (type === "array") return `${schemaTypeLabel(prop.items ?? {})}[]`;
  if (prop.enum && prop.enum.length > 0) return prop.enum.map((v) => JSON.stringify(v)).join(" | ");
  return type ?? "any";
}

function ToolCard({ tool }: { tool: AgentToolInfo }) {
  const { t } = useTranslation();
  const props = tool.input_schema.properties ?? {};
  const required = new Set(tool.input_schema.required ?? []);
  const names = Object.keys(props);
  return (
    <Card className="p-4">
      <div className="flex items-baseline justify-between gap-3">
        <code className="font-mono text-sm font-medium">{tool.name}</code>
        {names.length === 0 && (
          <span className="text-xs text-muted-foreground">{t("agent_guide_page.tools_no_params", { defaultValue: "no parameters" })}</span>
        )}
      </div>
      {tool.description && <p className="mt-1 text-sm text-muted-foreground">{tool.description}</p>}
      {names.length > 0 && (
        <div className="mt-3 overflow-x-auto">
          <table className="w-full text-xs">
            <tbody>
              {names.map((n) => {
                const p = props[n];
                return (
                  <tr key={n} className="border-t first:border-t-0">
                    <td className="py-1.5 pr-3 align-top font-mono whitespace-nowrap">
                      {n}
                      {required.has(n) ? <span className="text-destructive">*</span> : <span className="text-muted-foreground">?</span>}
                    </td>
                    <td className="py-1.5 pr-3 align-top font-mono text-muted-foreground whitespace-nowrap">{schemaTypeLabel(p)}</td>
                    <td className="py-1.5 align-top text-muted-foreground">{p.description ?? ""}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </Card>
  );
}

export function AgentGuidePage() {
  const { t } = useTranslation();
  const [tools, setTools] = useState<AgentToolInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");

  useEffect(() => {
    void listAgentTools()
      .then((list) => setTools(list.slice().sort((a, b) => a.name.localeCompare(b.name))))
      .catch((e: unknown) => setError(String(e)));
  }, []);

  const filtered = useMemo(() => {
    if (!tools) return null;
    const q = query.trim().toLowerCase();
    if (!q) return tools;
    return tools.filter((tool) => tool.name.toLowerCase().includes(q) || (tool.description ?? "").toLowerCase().includes(q));
  }, [tools, query]);

  return (
    <div className="mx-auto max-w-3xl px-4 py-8">
      <h1 className="mb-1 font-heading text-lg font-medium">
        {t("agent_guide_page.title", { defaultValue: "Инструменты MCP" })}
      </h1>
      <p className="mb-6 text-sm text-muted-foreground">
        {t("agent_guide_page.intro", {
          defaultValue: "Полный справочник инструментов, доступных агенту через MCP. Зачем и как запускать агента, петля следа к спецификации, план для человека —",
        })}{" "}
        <Link to="/docs/mcp-and-agents" className="underline underline-offset-2">
          {t("agent_guide_page.intro_manual_link", { defaultValue: "раздел руководства «ИИ-агенты и MCP»" })}
        </Link>
        {t("agent_guide_page.intro_end", { defaultValue: ". Подключение клиента —" })}{" "}
        <Link to="/mcp-setup" className="underline underline-offset-2">
          {t("app_header.mcp_setup", { defaultValue: "MCP" })}
        </Link>
        .
      </p>

      <Card className="mb-6 p-4">
        <h2 className="mb-2 text-sm font-medium">
          {t("agent_guide_page.tools_title", { defaultValue: "Справочник инструментов" })}
          {tools && <span className="ml-2 font-normal text-muted-foreground">({tools.length})</span>}
        </h2>
        <p className="mb-3 text-sm text-muted-foreground">
          {t("agent_guide_page.tools_body", {
            defaultValue:
              "Список и аргументы — прямо из tools/list протокола, не поддерживается вручную. * — обязательный параметр, ? — необязательный.",
          })}
        </p>
        <Input
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder={t("agent_guide_page.tools_search", { defaultValue: "Фильтр по имени или описанию" })}
          className="mb-3 max-w-sm"
        />
        {error && <p className="text-sm text-destructive">{error}</p>}
        {!tools && !error && <p className="text-sm text-muted-foreground">{t("common.loading", { defaultValue: "Загрузка…" })}</p>}
        {filtered && (
          <div className="flex flex-col gap-3">
            {filtered.map((tool) => (
              <ToolCard key={tool.name} tool={tool} />
            ))}
            {filtered.length === 0 && (
              <p className="text-sm text-muted-foreground">{t("agent_guide_page.tools_none", { defaultValue: "Ничего не найдено." })}</p>
            )}
          </div>
        )}
      </Card>
    </div>
  );
}
