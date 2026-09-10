import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { listAgentTools, type AgentToolInfo, type JsonSchemaProperty } from "@/api";

// "Сделай эту документацию доступной через сам гит, отдельной
// верхнеуровневой страницей, рядом с MCP, и добавь описание всех функций,
// доступных через MCP" (пользователь, 2026-09).
//
// Прозаическая часть зеркалит docs/ru/manual/11-mcp-and-agents.md §11.4.1
// и §11.8. Справочник инструментов не поддерживается вручную: он
// подтягивается из GET /agent-tools, который отдаёт тот же список и те же
// JSON-схемы аргументов, что и сам MCP-протокол (tools/list) -- добавленный
// или переименованный инструмент появляется здесь без правки этой
// страницы (agent_tools.rs's own doc: пропущенный инструмент в такой
// таблице -- это дыра, а не косметика).

function schemaTypeLabel(prop: JsonSchemaProperty): string {
  if (prop.anyOf && prop.anyOf.length > 0) {
    const parts = prop.anyOf.map(schemaTypeLabel).filter((p) => p && p !== "null");
    return parts.length > 0 ? parts.join(" | ") : "any";
  }
  const t = Array.isArray(prop.type) ? prop.type.filter((x) => x !== "null").join(" | ") : prop.type;
  if (t === "array") return `${schemaTypeLabel(prop.items ?? {})}[]`;
  if (prop.enum && prop.enum.length > 0) return prop.enum.map((v) => JSON.stringify(v)).join(" | ");
  return t ?? "any";
}

function ToolCard({ tool }: { tool: AgentToolInfo }) {
  const props = tool.input_schema.properties ?? {};
  const required = new Set(tool.input_schema.required ?? []);
  const names = Object.keys(props);
  return (
    <Card className="p-4">
      <div className="flex items-baseline justify-between gap-3">
        <code className="font-mono text-sm font-medium">{tool.name}</code>
        {names.length === 0 && <span className="text-xs text-muted-foreground">без параметров</span>}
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
        {t("agent_guide_page.title", { defaultValue: "Агенты: как и зачем их запускать" })}
      </h1>
      <p className="mb-6 text-sm text-muted-foreground">
        {t("agent_guide_page.intro", {
          defaultValue:
            "Эта страница — для человека, который собирается натравить ИИ-агента на репозиторий и хочет понимать, что это включает и зачем. Как подключить клиента — на",
        })}{" "}
        <Link to="/mcp-setup" className="underline underline-offset-2">
          {t("app_header.mcp_setup", { defaultValue: "MCP" })}
        </Link>
        .
      </p>

      <Card className="mb-6 p-4">
        <h2 className="mb-2 text-sm font-medium">{t("agent_guide_page.why_title", { defaultValue: "Почему это устроено именно так" })}</h2>
        <p className="mb-3 text-sm text-muted-foreground">
          {t("agent_guide_page.why_body", {
            defaultValue:
              "Платформа не даёт агенту «просто закоммитить». Каждое из ограничений ниже снимает конкретный риск и является структурным, а не проверкой, которую можно обойти.",
          })}
        </p>
        <div className="overflow-x-auto">
          <table className="w-full text-xs">
            <thead>
              <tr className="text-left text-muted-foreground">
                <th className="py-1.5 pr-3 font-medium">{t("agent_guide_page.why_col_limit", { defaultValue: "Ограничение" })}</th>
                <th className="py-1.5 font-medium">{t("agent_guide_page.why_col_prevents", { defaultValue: "Что предотвращает" })}</th>
              </tr>
            </thead>
            <tbody>
              <tr className="border-t align-top">
                <td className="py-1.5 pr-3">
                  <b>Propose, not merge.</b> Агент открывает только черновой MR на новой ветке; инструмента <code>merge</code> в MCP нет.
                </td>
                <td className="py-1.5 text-muted-foreground">Агент не вливает свой код в основную ветку сам. Решение о слиянии всегда за человеком.</td>
              </tr>
              <tr className="border-t align-top">
                <td className="py-1.5 pr-3">
                  <b>След к спецификации.</b> Агентская запись отклоняется без Agent Run и адоптированной задачи.
                </td>
                <td className="py-1.5 text-muted-foreground">
                  «Откуда взялось это изменение и что оно реализует» — не вопрос переписки, а строка в <code>agent_provenance</code>, видимая в <code>get_change_trace</code>.
                </td>
              </tr>
              <tr className="border-t align-top">
                <td className="py-1.5 pr-3">
                  <b>Ограниченный грант.</b> Дочерний грант живёт час, привязан к одному репозиторию и одной задаче, отзывается автоматически на терминальном статусе запуска.
                </td>
                <td className="py-1.5 text-muted-foreground">Утёкший или забытый токен агента не даёт доступа шире одной задачи и не живёт вечно.</td>
              </tr>
              <tr className="border-t align-top">
                <td className="py-1.5 pr-3">
                  <b>Риск-политика с одобрением человеком.</b> Действие, задевающее чувствительные пути или защищённую ветку, ставит запуск в <code>waiting_human</code>.
                </td>
                <td className="py-1.5 text-muted-foreground">Опасные изменения человек видит до того, как они попадут даже в ветку, а не после.</td>
              </tr>
              <tr className="border-t align-top">
                <td className="py-1.5 pr-3">
                  <b>Provenance.</b> Меняющие инструменты пишут субъект, тип токена (<code>human</code>/<code>agent</code>), модель, действие.
                </td>
                <td className="py-1.5 text-muted-foreground">Постфактум видно, что именно делал агент и под какой моделью.</td>
              </tr>
            </tbody>
          </table>
        </div>
      </Card>

      <Card className="mb-6 p-4">
        <h2 className="mb-2 text-sm font-medium">{t("agent_guide_page.loop_title", { defaultValue: "Петля следа" })}</h2>
        <p className="mb-3 text-sm text-muted-foreground">
          {t("agent_guide_page.loop_body", {
            defaultValue:
              "Запись в репозиторий токеном агента (propose_file_change, commit_workspace_changes, open_merge_request) отклоняется без следа — действующего Agent Run и адоптированной задачи. Требование — настройка уровня репозитория, по умолчанию «требовать». Отказ называет, чего не хватает: человек агенту эту последовательность объяснять не должен. Эта же петля — в рабочем соглашении, которое отдаёт get_working_agreement.",
          })}
        </p>
        <ol className="ml-4 flex list-decimal flex-col gap-2 text-sm">
          <li>
            <b>Привязать работу.</b> Изменение контракта поведения: <code>adopt_spec_change</code> превращает строки <code>tasks.md</code> в
            заявляемые задачи. Ad-hoc работа (правки тестов, инфры, оснастки, рефакторинг): <code>ensure_operations_change(repo_id)</code>
            один раз, затем <code>create_task(repository_change_id=…)</code> на каждый пункт. Постоянная сущность <code>operations</code> не
            появляется в <code>list_spec_changes</code>, не архивируется и всегда <code>IN_PROGRESS</code>.
          </li>
          <li>
            <b>Открыть запуск.</b> <code>create_agent_run</code> с <code>repository_change_id</code> + <code>agent_task_id</code>. Запуск открывает сам
            агент (нужен лишь <code>Write</code> на репозитории); человек — только там, где риск-политика требует одобрения.
          </li>
          <li>
            <b>Нести след.</b> <code>propose_file_change</code> / <code>open_merge_request</code> передают <code>agent_run_id</code> +{" "}
            <code>repository_change_id</code> + <code>agent_task_id</code>.
          </li>
          <li>
            <b>Завершить.</b> <code>complete_task</code>, когда инкремент готов.
          </li>
        </ol>
        <p className="mt-3 text-xs text-muted-foreground">
          {t("agent_guide_page.loop_forward", {
            defaultValue:
              "Правило действует вперёд: enforcement — только в момент вызова инструмента. MR без следа, открытые до включения правила, остаются как есть.",
          })}
        </p>
      </Card>

      <Card className="mb-6 p-4">
        <h2 className="mb-2 text-sm font-medium">{t("agent_guide_page.plan_title", { defaultValue: "План для человека" })}</h2>

        <h3 className="mt-3 mb-1 text-xs font-medium tracking-wide text-muted-foreground uppercase">
          {t("agent_guide_page.plan_setup", { defaultValue: "Разовая настройка репозитория (Admin)" })}
        </h3>
        <ol className="ml-4 flex list-decimal flex-col gap-1.5 text-sm">
          <li>
            <b>Зарегистрировать репозиторий как System</b> (если спеки живут в нём самом): <code>ensure_system_for_repository(repo_id)</code>
            через MCP либо <code>POST /orgs/{`{id}`}/system-repositories</code>. После этого пуши в <code>openspec/changes/…</code> становятся
            spec-источником.
          </li>
          <li>
            <b>Проверить рабочее соглашение</b> на{" "}
            <Link to="/mcp-setup" className="underline underline-offset-2">
              {t("app_header.mcp_setup", { defaultValue: "MCP" })}
            </Link>{" "}
            → раздел «Agent working agreement» → выбрать репозиторий. Это то, что получит агент по <code>get_working_agreement</code>. Пусто —
            положить <code>openspec/config.yaml</code> в репозиторий либо объявить через <code>PUT /repos/{`{id}`}/working-agreement/declaration</code>.
          </li>
          <li>
            <b>Настройка следа</b> (<code>agent_write_trace_policy</code>) — по умолчанию «требовать», обычно менять не нужно. Отключить имеет
            смысл, только если репозиторий вообще не работает по spec-driven и вы сознательно принимаете, что агентские MR в нём не
            прослеживаются.
          </li>
        </ol>

        <h3 className="mt-4 mb-1 text-xs font-medium tracking-wide text-muted-foreground uppercase">
          {t("agent_guide_page.plan_launch", { defaultValue: "Как запустить агента" })}
        </h3>
        <ol className="ml-4 flex list-decimal flex-col gap-1.5 text-sm">
          <li>
            <b>Выпустить PAT для агента</b> —{" "}
            <Link to="/agent-grants" className="underline underline-offset-2">
              {t("app_header.agent_grants", { defaultValue: "Agent grants" })}
            </Link>{" "}
            (там же — сужение по репозиториям, инструментам и TTL).
          </li>
          <li>
            <b>Дать агенту минимум:</b> URL платформы, <code>repo_id</code>, PAT. Остальное агент берёт сам: <code>initialize</code> → поле{" "}
            <code>instructions</code> велит начать с <code>get_working_agreement</code> → правила, контекст проекта и порядок работы с петлёй.
          </li>
          <li>
            <b>Агент идёт по порядку</b> — человеку вмешиваться не нужно (см. «Петля следа» выше).
          </li>
        </ol>

        <h3 className="mt-4 mb-1 text-xs font-medium tracking-wide text-muted-foreground uppercase">
          {t("agent_guide_page.plan_during", { defaultValue: "Роль человека во время работы" })}
        </h3>
        <ul className="ml-4 flex list-disc flex-col gap-1.5 text-sm">
          <li>
            <b>Одобрять риск.</b> Если запуск ушёл в <code>waiting_human</code> — открыть его на странице Agent Run и вызвать{" "}
            <code>approve_agent_run_policy</code> <b>человеческим</b> токеном. Агент сам себя одобрить не может.
          </li>
          <li>
            <b>Ревьюить и сливать.</b> Черновой MR агента → прочитать дифф, <code>mark_ready</code>, слить. Инструмента слияния у агента нет —
            это всегда ваше действие.
          </li>
        </ul>

        <h3 className="mt-4 mb-1 text-xs font-medium tracking-wide text-muted-foreground uppercase">
          {t("agent_guide_page.plan_verify", { defaultValue: "Как проверить, что сделал агент" })}
        </h3>
        <ul className="ml-4 flex list-disc flex-col gap-1.5 text-sm">
          <li>
            Страница <b>«Agent activity»</b> репозитория — список действий с бейджем <code>human</code>/<code>agent</code> и моделью.
          </li>
          <li>
            <code>get_change_trace(system_id, slug)</code> — задачи, MR, ревью и решения одной спецификационной работы в одном месте.{" "}
            <span className="text-muted-foreground">(Ad-hoc работа под <code>operations</code> сюда пока не попадает — её след смотрят на странице Agent activity.)</span>
          </li>
          <li>
            <code>get_agent_run(repo_id, run_id)</code> — одна временная лента запуска: предложенные изменения, обратная связь, решения, расход, исход.
          </li>
        </ul>
      </Card>

      <Card className="mb-6 p-4">
        <h2 className="mb-2 text-sm font-medium">
          {t("agent_guide_page.tools_title", { defaultValue: "Справочник инструментов MCP" })}
          {tools && <span className="ml-2 font-normal text-muted-foreground">({tools.length})</span>}
        </h2>
        <p className="mb-3 text-sm text-muted-foreground">
          {t("agent_guide_page.tools_body", {
            defaultValue:
              "Полный список зарегистрированных MCP-инструментов и их аргументов — прямо из tools/list протокола, не поддерживается вручную. * — обязательный параметр, ? — необязательный.",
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
