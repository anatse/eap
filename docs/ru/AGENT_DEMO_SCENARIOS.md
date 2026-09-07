# Сценарии агентной разработки для Enterprise Git Platform

Этот документ — сценарий демонстрации для стратегического партнёра. Его цель —
показать не «чат с кодом», а жизненный цикл изменения, в котором ИИ-агент
является отдельным, ограниченным и проверяемым участником разработки.

Точка входа для человека на демо-стенде:

`https://localhost:5173/repos/8099b55b-9f5d-4c55-ae57-0f109ca80a3c/tree`

Реальный MCP endpoint backend-а: `https://localhost:8080/mcp`.
UI на `5173` — это интерфейс человека; агент работает через MCP и не должен
скрейпить UI.

## 1. Итоговая оценка возможностей

| Возможность | Оценка | Что реально есть сейчас |
|---|---|---|
| Agent-Ready / MCP | **Готово к показу** | Streamable HTTP MCP, 26 типизированных инструментов, Casbin-проверка на каждом вызове, scoped PAT по репозиториям/инструментам/путям/TTL, отзыв токена, provenance и аудит |
| Безопасное изменение кода | **Готово к показу** | `propose_file_change` создаёт атомарный коммит только в новой ветке; `open_merge_request` по умолчанию создаёт draft MR; merge и `mark-ready` отсутствуют у MCP-агента |
| Векторный поиск | **Готово, но с узким corpus** | pgvector + локальная multilingual ONNX-модель; семантический поиск по индексированным сообщениям коммитов, ACL-фильтрация на выдаче |
| Code Intelligence | **Готово к показу** | On-demand `rust-analyzer scip`, определения и ссылки символов; сейчас это Rust и ручной запуск индексации |
| Изолированная проверка | **Готово к показу при наличии Kubernetes** | Эфемерный Job, отдельный короткоживущий PAT, allowlist образов, результат в `agent/validate` check run, совместимость с Merge Gate |
| Автоматическая проверка MR | **Готово с условиями** | `.platform/verify.yaml` на target-ветке; проверка запускается для non-draft MR и не поддерживает cross-fork MR |
| OpenSpec | **Foundation готов** | Парсер, стабильные `REQ-*`, сценарии, findings, Git → Postgres projection, REST/UI чтение и защита last-good projection при ошибочном push |
| OpenSpec → агент → код | **Пока storyboard / следующий этап** | Нет MCP-чтения `spec_change`, adoption OpenSpec-задач в `agent_task`, multi-repo workspace и полной traceability-цепочки |

Главный продаваемый тезис уже подтверждается кодом: платформа предоставляет
агенту безопасный рабочий контур — контекст → предложение → MR → проверка →
человеческое решение. Векторный поиск сегодня следует позиционировать как
семантический поиск по истории изменений и RAG-зачаток, а не как уже готовый
семантический поиск по миллионам строк файлов.

Не следует говорить, что «у конкурентов этого нет», без отдельного
конкурентного исследования. Корректная формулировка для демо: «мы показываем
агентную инфраструктуру и проверяемый жизненный цикл изменения, а не только
встроенный AI-чат».

## 2. Как подготовить стенд

Для показа лучше использовать отдельный демонстрационный репозиторий, а не
менять содержимое репозитория из URL. Сценарий должен быть воспроизводимым и
оставлять после себя понятные артефакты.

Подготовьте:

1. Репозиторий с небольшим реальным проектом, например Rust-сервисом:
   `Cargo.toml`, `src/`, тест и один намеренно оставленный дефект.
2. Историю из нескольких коммитов с разными формулировками одной темы. Это
   нужно, чтобы семантический запрос находил коммит без совпадения ключевых
   слов.
3. `.platform/verify.yaml` в target-ветке. Пустой
   `APP_VALIDATION_IMAGE_ALLOWLIST` (по умолчанию) не ограничивает образ;
   если оператор задал непустой allowlist, образ должен входить в него,
   иначе вызов отклоняется.
4. OpenSpec-дерево:

   ```text
   openspec/
     config.yaml
     specs/
       authentication/
         spec.md
   ```

   В `spec.md` разместите как минимум один стабильный идентификатор:
   `<!-- id: REQ-AUTH-001 -->`, требование и `#### Scenario:`.
5. Доступный Kubernetes-кластер. Если его нет, сценарий должен явно показать
   `SKIP` для sandbox, а не изображать успешную проверку.
6. Два или три агентских гранта, созданных человеком на странице **Agent
   grants**: например `scout`, `developer`, `reviewer`. Каждый грант должен
   иметь минимальный `tool_allowlist`, ограничение на репозиторий и короткий
   TTL.

Готовый базовый live-прогон уже есть в
[`demo/scenario_agent_gateway.sh`](../../demo/scenario_agent_gateway.sh).
Он проверяет MCP, browse/search, proposal, MR, rationale graph, SCIP,
semantic search, Kubernetes validation, provenance и отказ без авторизации.

## 3. Главный сценарий: «Жизнь агента»

Рекомендуемая длительность — 8–12 минут. Участники:

- **Human owner** — создаёт грант и в конце принимает решение;
- **Scout agent** — находит нужный контекст;
- **Developer agent** — предлагает изменение;
- **Verifier** — sandbox/автоматическая проверка;
- **Reviewer agent** — читает diff и оставляет агентское ревью;
- **Human reviewer** — единственный участник, который переводит draft в ready
  и допускает merge.

### Сцена 1. Человек выдаёт агенту ограниченную способность

На странице `https://localhost:5173/agent-grants` оператор создаёт грант:

```text
name:             developer-demo
repositories:     только demo-репозиторий
tools:            semantic_search_commits, get_file_content,
                  find_code_references, propose_file_change,
                  open_merge_request, get_diff, post_check_run
path globs:       src/**, tests/**
TTL:              1 hour
```

Важная реплика ведущего: Casbin отвечает за обычное право субъекта, а grant
только сужает его; агент не получает доступ к новым данным через MCP. После
создания токен показывается один раз. В конце демо тот же грант отзывается, и
следующий запрос агента должен немедленно завершиться отказом.

### Сцена 2. Агент собирает контекст, а не получает весь репозиторий

Агент устанавливает MCP-сессию и вызывает:

```text
list_repositories()
semantic_search_commits(
  repo_id=<repo>,
  query="пользователь не может войти после истечения сессии"
)
get_file_content(repo_id=<repo>, path="src/auth/session.rs")
index_repository(repo_id=<repo>)
find_code_references(repo_id=<repo>, query="SessionValidator")
explain_commit(repo_id=<repo>, commit=< найденный sha >)
```

Что надо проговорить:

- semantic search находит смысловой аналог, даже если в commit message нет
  слов из запроса;
- `find_code_references` даёт точные определения/ссылки SCIP, а не результат
  grep;
- `explain_commit` связывает изменение с decision record, MR, review и task
  reference;
- каждый результат повторно ACL-фильтруется.

На экране человека параллельно можно открыть дерево репозитория и страницу
коммитов. Сам семантический MCP-ответ сегодня лучше показывать рядом в
MCP Inspector/терминале: отдельного UI для semantic query пока нет.

### Сцена 3. Агент предлагает изменение

Developer agent исправляет дефект одним атомарным MCP-вызовом:

```text
propose_file_change(
  repo_id=<repo>,
  base_ref="main",
  new_branch="agent/fix-session-expiry",
  files=[
    {path: "src/auth/session.rs", content: <исправленный файл>},
    {path: "tests/session_expiry.rs", content: <регрессионный тест>}
  ],
  message="fix: reject expired sessions consistently"
)
```

Затем:

```text
open_merge_request(
  repo_id=<repo>,
  source_branch="agent/fix-session-expiry",
  target_branch="main",
  title="Fix session expiry handling"
)
```

Человек открывает MR в UI и видит настоящий diff. Обязательно показать два
свойства безопасности:

- proposal создаёт только новую ветку и не может перезаписать существующий
  ref;
- MR, открытый агентом, — draft по умолчанию и не может быть слит, пока
  человек явно не вызовет `mark-ready`.

Затем агент может получить тот же объект через `get_merge_request` и
`get_diff`, но не может вызвать merge.

### Сцена 4. Изменение проверяется в изолированном окружении

Есть два режима показа.

**Ручной pre-MR режим.** Агент вызывает:

```text
validate_proposed_change(
  repo_id=<repo>,
  ref=<sha proposal>,
  image="<image из allowlist>",
  command=["cargo", "test"]
)
```

В ответе видны `succeeded`, `outcome` и логи. Нужно отдельно подчеркнуть,
что Job клонирует код новым временным PAT, который после завершения отзывается;
долгоживущий токен агента в Job не передаётся.

**Автоматический MR режим.** Для более сильной сцены заранее положите
`.platform/verify.yaml` в target-ветку. После того как человек переводит draft
MR в ready, consumer `verify-trigger` читает конфигурацию target-ветки и
запускает ту же sandbox-функцию. Результат появляется как check run
`agent/validate` и участвует в Merge Gate.

На экране MR покажите:

1. check `agent/validate`;
2. логи/детали проверки;
3. блокировку merge при failure;
4. повторный успешный прогон и разблокировку после выполнения остальных
   правил.

Точная формулировка: **векторный поиск помог агенту найти контекст, а
sandbox/Check Run доказал исполнимость изменения**. Сейчас это два связанных,
но разных механизма; не стоит называть sandbox «проверкой через векторный
поиск».

### Сцена 5. Ревью и человеческое решение

Reviewer agent получает отдельный грант только на чтение diff и публикацию
check/review:

```text
get_diff(repo_id=<repo>, mr_id=<mr>)
list_mr_reviews(repo_id=<repo>, mr_id=<mr>)
submit_review(repo_id=<repo>, mr_id=<mr>, state="approved")
post_check_run(repo_id=<repo>, sha=<sha>, context="agent/review", ...)
```

Если политика репозитория требует human approval, агентское approval не
подменяет его. Human reviewer нажимает `mark-ready`/merge в UI только после
успешных checks. После merge откройте **Agent activity** и покажите цепочку
`propose_file_change → open_merge_request → validate_proposed_change` с
субъектом, типом токена и исходом проверки.

Финальный кадр — отзыв `developer-demo` на странице **Agent grants** и
повторный MCP-вызов, который получает отказ. Это превращает «агент может
писать код» в «агент может писать код только в управляемой зоне и его можно
мгновенно остановить».

## 4. Сценарий: «OpenSpec превращается в инженерный контекст»

Эту сцену нужно показывать в двух слоях: что уже работает и куда развивается
полный SDD-loop.

### Что можно показать сейчас

1. В репозитории появляется `openspec/specs/authentication/spec.md` с
   `REQ-AUTH-001` и BDD-сценарием.
2. Push запускает импорт. Git остаётся source of truth, Postgres хранит
   projection с `source_sha`.
3. Человек открывает в UI вкладку **Specifications** у репозитория:
   `https://localhost:5173/repos/<repo-id>/spec`.
4. На странице видны capability, requirement и scenario. При ошибочном
   следующем push UI показывает parse error, но продолжает показывать
   последнюю корректную projection.
5. Через REST можно получить requirement по стабильному ID. ID выделяется
   платформой через `POST /systems/{id}/spec/requirement-ids`.

Это уже сильная демонстрация того, что спецификация становится наблюдаемым
инженерным объектом, а не просто markdown-файлом.

### Полный целевой storyboard для партнёра

```text
System + spec repository
        ↓
OpenSpec requirement REQ-AUTH-001
        ↓
spec_change: change-session-expiry
        ↓
scope: auth-service + api + tests
        ↓
agent reads requirement and adopts task
        ↓
agent creates coordinated branches / code
        ↓
SCIP + semantic context + sandbox validation
        ↓
MRs, checks, reviews, human merge
        ↓
requirement → task → commit → MR → outcome
```

Последние четыре шага — это целевое развитие Phase 9, а не текущая готовая
функция: MCP-инструменты чтения `spec_change`, adoption задач в `agent_task`,
multi-repo workspace и полная traceability-цепочка ещё не реализованы. В
продающем видео их нужно маркировать как **roadmap**, либо сначала довести до
рабочего dogfood-сценария. Иначе партнёр легко обнаружит разрыв между
«спецификация видна в UI» и «агент сам получил задачу из спецификации».

## 5. Сценарий: «Несколько агентов с разделением обязанностей»

Ценность платформы — не один универсальный бот, а управляемая фабрика ролей:

| Роль | Разрешённые действия | Результат |
|---|---|---|
| Scout | semantic search, browse, SCIP, rationale | контекст и список затронутых мест |
| Developer | чтение + `propose_file_change` | новая ветка и MR |
| Verifier | `validate_proposed_change`, `post_check_run` | исполнимое доказательство |
| Reviewer | `get_diff`, `submit_review` | машинное ревью |
| Human | `mark-ready`, merge, отзыв гранта | окончательное решение |

Для демонстрации можно создать задачу через `POST /repos/<id>/tasks`, после
чего Developer agent вызывает `list_open_tasks`, `claim_task` и
`complete_task`. Два агента, одновременно пытающиеся claim-нуть одну задачу,
должны показать один успех и один атомарный конфликт — это хороший короткий
пример координации без двойной работы.

Главная фраза сцены: **права, роли, история и результат принадлежат платформе;
модель агента может меняться**.

## 6. Матрица доказательств для презентации

| Что заявляем | Чем доказываем |
|---|---|
| MCP — настоящий протокол, а не REST-обёртка | `demo/scenario_agent_gateway.sh`, initialize + `tools/call` через `/mcp` |
| Агент не пересекает ACL | MCP negative checks и ACL-фильтрация в `apps/server` tests |
| Proposal безопаснее прямого push | новый branch-only ref path и draft MR; test `mcp_propose_file_change_tool_creates_a_real_branch_and_never_overwrites_an_existing_one` |
| Семантика — не grep | `mcp_semantic_search_commits_tool_ranks_by_real_meaning_and_is_acl_gated` |
| Изменение реально запускается | `mcp_validate_proposed_change_tool_runs_a_real_isolated_k8s_job_that_checks_out_and_reports_pass` |
| Validation входит в Merge Gate | check run `agent/validate`, тесты automatic verify и UI MR Checks |
| Происхождение действия видно человеку | `/repos/<id>/agent-activity`, `AgentActivityPage`, `web/e2e/agent_activity.spec.ts` |
| Agent grant можно отозвать | `/agent-grants`, `DELETE /pats/{id}`, следующий вызов получает отказ |
| OpenSpec не ломает последнюю рабочую версию | `GET /repos/<id>/spec`, parse error banner и `last_good_sha` |

## 7. Что не обещать на текущем демо

- «Векторный поиск уже ищет по всему коду и документации» — пока основной
  semantic corpus состоит из commit messages; для file/docs/MR/ADR embeddings
  нужен отдельный следующий срез.
- «OpenSpec сам раздаёт задачи агентам и собирает multi-repo change» — это
  Phase 9c–9e roadmap.
- «Агент сам мержит код» — это намеренно запрещено текущей моделью
  `propose-not-merge`.
- «Встроен собственный CI/CD engine» — платформа использует внешний CI/CD и
  собственный sandbox/check-run путь; in-house pipeline engine не является
  текущей функцией.
- «Kata включён всегда» — Kata используется только если оператор настроил
  `APP_KATA_RUNTIME_CLASS`; иначе Job работает через обычный cluster runtime.
- «Sandbox запустится на любом стенде» — нужны Kubernetes и сетевой маршрут
  от Job к git endpoint; если оператор настроил непустой
  `APP_VALIDATION_IMAGE_ALLOWLIST`, образ также должен входить в него.

## 8. Рекомендованный финальный pitch

> Enterprise Git Platform — это не Git с прикрученным чат-ботом. Это
> управляемая среда, где агент получает минимально необходимые права,
> самостоятельно находит контекст в инженерной истории, предлагает изменение
> в безопасной ветке, проходит изолированную исполняемую проверку, оставляет
> проверяемый след и передаёт человеку только готовый к решению Merge Request.
>
> Следующий шаг — поднять этот же контур над System-level OpenSpec: requirement
> будет не документом рядом с кодом, а входом в координацию задач между
> репозиториями и агентами.
