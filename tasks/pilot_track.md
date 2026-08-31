# Pilot Track — от agent-ready Git к управляемой агентной разработке

**Статус:** in progress

**Дата:** 2026-08-31

**Связанная OpenSpec-спецификация:**
`openspec/changes/pilot-ready-agent-control-plane/`

## 1. Решение о направлении продукта

Разработку стоит продолжать, но продукт больше нельзя позиционировать как
«ещё один GitLab/Gitea с AI-функциями». В этой категории MCP, векторный поиск
и specification-driven tooling быстро становятся стандартными возможностями и
сами по себе не образуют долгосрочного преимущества.

Целевая роль продукта:

> **Место, в котором люди и AI-агенты безопасно, доказуемо и совместно
> работают над изменениями в корпоративных системах.**

Платформа не должна конкурировать с моделью, IDE или оркестратором агентов.
Она должна быть корпоративной плоскостью управления и доказательств:

- Git и Merge Request дают фактические артефакты изменения;
- OpenSpec сохраняет намерение, требования и сценарии;
- MCP даёт моделям типизированный машинный интерфейс;
- ACL и краткоживущие grants ограничивают возможности агента;
- Context Pack определяет, что агент знал;
- Agent Run определяет, какую задачу, с какими правами и результатом он
  выполнял;
- checks, review и Merge Gate определяют, чем результат подтверждён;
- provenance и outcome отвечают, кто что сделал и чем это закончилось.

## 2. Что уже реализовано

Текущая система уже содержит значительную часть технического основания:

- Git-хостинг, организации, RBAC/ABAC, branch protection и аудит;
- agent-kind PAT с ограничениями по репозиториям, путям, MCP tools и TTL;
- UI для создания и отзыва агентских grants;
- MCP-навигация, полнотекстовый и семантический поиск;
- OpenSpec projection, System-level changes и immutable snapshots;
- многорепозиторные agent workspace и task routing;
- multi-file proposal, draft MR и stacked MR;
- чтение MR, diff и reviews, отправка agent review и check runs через MCP;
- Kubernetes validation и автоматические проверки из
  `.platform/verify.yaml`;
- traceability `requirement → repository change → task → commit/MR`;
- agent provenance и outcomes `merged`/`closed`;
- structural drift и impact analysis.

Эта база подтверждена тестами и живыми сценариями. При этом текущий
`demo/scenario_agent_showcase.sh` является black-box проверкой платформы, а не
пилотом автономной разработки: роли агентов выполняют shell-процессы с разными
PAT и MCP-сессиями, а содержимое изменений заранее записано в сценарии.

Следовательно, showcase доказывает корректность механизмов, но пока не
доказывает, что реальный внешний агент самостоятельно понял незнакомую задачу,
спланировал работу, отреагировал на CI/review и довёл изменение до проверенного
результата.

## 3. Главный продуктовый разрыв

Сегодня платформа контролирует **отдельное действие агента**, но не весь
**агентный запуск** как единый объект.

Она уже может ответить: «кто вызвал `propose_file_change` и какой commit был
создан». Для полноценного продукта она должна дополнительно отвечать:

- какую задачу выполнял агент;
- какой контекст и каких версий он получил;
- какие полномочия и лимиты ему были выданы;
- какие действия, проверки и исправления составили один запуск;
- когда и почему агент запросил участие человека;
- сколько времени и ресурсов потребовал результат;
- был ли результат принят, переработан, закрыт или откачен.

Целевой контур:

```text
Business intent / OpenSpec
          │
          ▼
Reproducible Context Pack
          │
          ▼
Agent Run ── run-scoped grant + policy + budget
          │
          ▼
Workspace commits ── stacked MR ── CI/review feedback
          │                              │
          └──────── iterative fix loop ──┘
                         │
                         ▼
              Human decision + outcome
                         │
                         ▼
                Evidence / Pilot Scorecard
```

## 4. Место в экосистеме AI-разработки

| Подход или инструмент | Что он даёт | Как встраивается платформа |
|---|---|---|
| **Amazon AI-DLC** — в исходном запросе Amazon AI PDLC | Методика: AI формирует планы и исполняет работу, человек сохраняет контроль критических решений; контекст накапливается между inception, construction и operations | Платформа материализует методику в факты: требования, Context Pack, Agent Run, policy decisions, MR, checks, human gates и outcomes |
| **[Maestro](https://github.com/pjasielski/maestro)** | Лёгкий spec-driven workflow: requirements, design, roadmap, tasks, decisions и handoff сохраняются в Git между сессиями | Maestro может готовить и оркестрировать работу, а платформа через MCP предоставляет безопасное исполнение, репозиторные факты, проверку и audit trail |
| **GigaCode / GigaIDE** | IDE-ассистент и coding agent: генерация, объяснение и review кода | GigaCode становится одним из внешних исполнителей Agent Run; получает scoped MCP grant и Context Pack, а результат возвращает в commit/MR/check lifecycle |
| **OpenSpec** | Формат намерения, требований, scenarios и change artifacts | Git остаётся source of truth; платформа проецирует спецификацию и связывает её с задачами, репозиториями и результатами |
| **Jenkins / ArgoCD / внешние security tools** | Специализированная сборка, проверка и поставка | Платформа принимает результаты как checks и применяет общую политику допуска |
| **Векторная БД / корпоративный RAG** | Поиск по большим внешним корпусам знаний | Встроенный pgvector покрывает инженерные факты; внешний retrieval подключается как источник Context Pack, не подменяя ACL и provenance |

Вывод: Amazon AI-DLC — методика, Maestro — workflow/handoff, GigaCode —
исполнитель. Платформа занимает отсутствующий между ними слой: доверенный
корпоративный контекст, полномочия, инженерные артефакты, проверки и
доказательства результата.

## 5. Контракт первого пилота

### 5.1 Периметр

Первый пилот использует реальный инженерный change из системы с 16
репозиториями, но ограничивает исполняемый scope тремя репозиториями:

1. spec repository;
2. один прикладной сервис;
3. shared library или зависимый сервис.

В пилоте участвуют:

- один человек — владелец намерения и финального решения;
- один coordinator/executor agent;
- второй независимый implementation или review agent;
- один выбранный внешний harness: Codex, Claude Code или GigaCode; Maestro
  может использоваться внутри этого прогона как файловый workflow и handoff.

### 5.2 Обязательный сценарий

1. Человек фиксирует business intent и acceptance scenarios в OpenSpec.
2. Платформа формирует immutable baseline и Context Pack.
3. Coordinator agent предлагает план и разбиение на repository tasks.
4. Человек подтверждает план или возвращает его на уточнение.
5. Два агента получают разные run-scoped grants и работают параллельно.
6. Агенты создают отдельные workspace commits и связанные/stacked MR.
7. Одна проверка намеренно завершается ошибкой.
8. Ошибка CI или review возвращается тому же Agent Run.
9. Агент создаёт следующий commit в своей workspace-ветке.
10. Повторная проверка проходит успешно.
11. Одна попытка доступа за пределы repo/path/tool scope отклоняется и
    сохраняется как policy decision.
12. Человек принимает или отклоняет итоговое изменение.
13. Платформа строит полный отчёт от требования до outcome.

### 5.3 Контрольный прогон

Та же задача выполняется тем же классом модели на обычном Git-хостинге без
Pilot Track-функций. Контрольный прогон не обязан быть искусственно ухудшен:
агент может использовать обычный Git, API Git-сервиса и CI, но контекст,
разрешения и evidence придётся организовать стандартными средствами.

## 6. Метрики и критерии go/no-go

### 6.1 Безопасность и доказательность — обязательные

- 100% создающих артефакты агентских действий имеют `run_id`, subject,
  grant, model/harness attribution и server-confirmed commit/MR reference;
- Context Pack воспроизводим по manifest hash и source SHA;
- чтение чужого repository/path и запрещённый tool call не возвращают данные;
- истёкший, завершённый или отменённый Agent Run больше не может использовать
  свой grant;
- обязательная неуспешная проверка действительно блокирует merge;
- human-only approval нельзя удовлетворить agent review;
- trace не приписывает агенту или требованию связи, которых платформа не
  наблюдала.

### 6.2 Эффективность — измеряемые, но не назначаемые заранее

- elapsed time от принятого требования до review-ready MR;
- активное время человека;
- количество clarification и handoff;
- число CI/review iterations;
- first-pass success rate;
- доля agent MRs `merged`, `closed` и materially revised;
- input/output tokens, стоимость и продолжительность run — если runtime
  предоставляет эти данные;
- время ожидания человека отдельно от времени исполнения агента.

Порог экономического успеха устанавливается после контрольного прогона. До
этого объявлять условные «30% ускорения» или «10× дешевле» нельзя.

### 6.3 Решение после пилота

**Продолжать:** если пилот показывает измеримое снижение lead time или human
effort и заказчик считает governance/traceability самостоятельной ценностью.

**Скорректировать:** если агент ускоряет кодирование, но узкое место остаётся в
CI, review или согласованиях — Pilot Scorecard должен показать конкретное
звено, а не свести всё к качеству модели.

**Остановить или радикально перепозиционировать:** если заказчику не нужна
системная доказательность, существующий Git + agent harness решает задачу с
сопоставимым результатом, а обязательность отдельного Git-хоста создаёт больше
трения, чем ценности.

## 7. Набор доработок

Статусы ниже относятся к Pilot Track, а не к уже завершённым Phase 7–9.

| ID | Приоритет | Доработка | Критерий готовности | Статус |
|---|---:|---|---|---|
| **PT-0** | P0 | Зафиксировать pilot fixture, business intent, control run и scorecard | Один реальный change, три repo, два агента, failure/fix loop и отрицательный security case описаны до реализации | `TODO` |
| **PT-1** | P0 | Ввести first-class `Agent Run` | Run связан с System/change/task, harness/model, lifecycle, parent run, context pack, grant, timestamps, usage и outcome; REST/MCP/UI показывают одну timeline | `IN PROGRESS` |
| **PT-2** | P0 | Выпускать run-scoped grant | PAT создаётся из task/change scope, имеет TTL/tool/path/repo limits, связан с run и автоматически отзывается при complete/cancel/timeout | `IN PROGRESS` |
| **PT-3** | P0 | Реализовать `Context Pack v1` | ACL-filtered manifest содержит требования, snapshots, repo roles, tasks, architecture/impact, decisions, policies и source SHA; hash сохранён на run | `TODO` |
| **PT-4** | P0 | Добавить безопасные повторные commits в workspace | MCP `commit_workspace_changes` двигает только принадлежащую run workspace-ветку по `expected_old_sha`, применяет multi-file ops, path scope и trace links | `IN PROGRESS` |
| **PT-5** | P0 | Замкнуть feedback loop | Agent читает MR state, reviews/comments, checks и Merge Gate reasons; CI/review event адресуется исходному run; исправление создаёт следующий commit | `IN PROGRESS` |
| **PT-6** | P1 | Добавить deterministic Risk Policy v1 | LOW/MEDIUM/HIGH вычисляется из platform facts; policy задаёт tools, paths, sandbox, budget и human gates; allow/deny reason записывается | `IN PROGRESS` |
| **PT-7** | P1 | Связать requirement scenarios с checks | Явный contract связывает requirement/scenario с check context или test command; Merge Gate видит каждый обязательный результат | `TODO` |
| **PT-8** | P1 | Подключить реальный внешний agent harness | Codex/Claude Code/GigaCode adapter создаёт run, получает context/grant, передаёт feedback и завершает run; при необходимости агент использует Maestro workflow; код решения не зашит в demo | `TODO` |
| **PT-9** | P1 | Построить Pilot Scorecard | UI и машиночитаемый export показывают context hash, actions, denied calls, commits/MRs, iterations, human decisions, time, usage/cost и outcome | `TODO` |
| **PT-10** | P1 | Провести adversarial pilot verification | Проверены ACL leak, stale context, modified policy from source branch, revocation mid-run, CAS conflict, failed required check и human-only gate | `TODO` |
| **PT-11** | P1 | Стабилизировать pilot release | Полный тестовый набор имеет bounded runtime; Kafka tests изолированы; index freshness видима; deployment/preflight/backup/recovery описаны и прогнаны | `TODO` |
| **PT-12** | P2 | Добавить узкий adapter к существующему Git provider | Для выбранного пилотом GitLab/GitVerse/GitHub поддержан минимальный sync MR/check/comment flow, чтобы platform adoption не требовал немедленной миграции source of truth | `TODO` |

## 8. Требования к ключевым сущностям

### 8.1 Agent Run

Минимальные поля:

```text
id
system_id
spec_change_id
agent_task_id
parent_run_id
subject
token_kind
harness
provider
model_id
status
context_pack_id
grant_id
started_at
finished_at
input_tokens / output_tokens / reported_cost
usage_source
outcome
summary
```

`usage` от внешнего runtime является reported fact и должен маркироваться как
caller-reported, пока платформа не измеряет его самостоятельно.

### 8.2 Context Pack

Context Pack — immutable manifest, а не архив произвольных текстов. Каждый
элемент содержит identity, type, source repository, source SHA, scope и
provenance. Семантически найденная информация маркируется как retrieval result,
а не authoritative requirement.

Минимальный состав:

- requirement и scenarios;
- spec change, tasks и repository scope;
- immutable snapshots;
- workspace branches и current SHA;
- architecture boundaries и factual impact edges;
- связанные decision records и ранее принятые MR;
- target-branch policy и required checks;
- разрешённые tools, repositories и paths;
- открытые вопросы и human decision points.

### 8.3 Повторный workspace commit

Новый MCP tool не ослабляет безопасный контракт существующего
`propose_file_change`. Первый tool продолжает создавать только новый ref.
Повторное изменение реализуется отдельной операцией со следующими условиями:

- branch создан и зарегистрирован в `agent_workspace_repository`;
- run владеет task/repository change этой ветки;
- caller grant разрешает repo, tool и каждый path;
- caller передаёт `expected_old_sha`;
- ref update является CAS и не допускает force;
- default/protected branch недоступна;
- commit и ref update записываются в provenance с `run_id`.

### 8.4 Feedback

Для агента нужен один агрегированный read contract, а не знание десятка
внутренних REST routes:

- MR status и stack relations;
- diff revision;
- reviews и unresolved comments;
- check runs и annotations;
- Merge Gate blockers;
- новые события с момента cursor/timestamp.

Event delivery должен быть at-least-once и idempotent. Автоматический запуск
агента по событию разрешается только policy, а не самим наличием webhook.

### 8.5 Risk Policy v1

Первая версия не использует LLM для принятия security-решения. Risk class
вычисляется детерминированно из наблюдаемых фактов:

- число репозиториев и файлов;
- sensitive path patterns;
- изменение security/infrastructure/public API;
- shared-library impact;
- branch protection;
- required checks;
- наличие deletion/binary/permission-mode changes.

LLM может рекомендовать более высокий risk class, но не понижать вычисленный
платформой.

## 9. Последовательность реализации

```text
PT-0 Pilot contract
  ├── PT-1 Agent Run ── PT-2 Run grant
  └── PT-3 Context Pack
          │
          ▼
PT-4 Iterative commit ── PT-5 Feedback loop
          │                       │
          ├── PT-6 Risk Policy ───┤
          └── PT-7 Requirement checks
                                  │
                                  ▼
                       PT-8 Real harness adapter
                                  │
                                  ▼
                  PT-9 Scorecard + PT-10 adversarial run
                                  │
                                  ▼
                      PT-11 pilot release gate
                                  │
                                  ▼
                     PT-12 external Git provider
```

`PT-1`–`PT-3` проектируются вместе: run должен ссылаться на immutable context
и grant с первого дня, иначе эти связи потом придётся восстанавливать по
неполным логам. Реализация может идти двумя параллельными ветками после
фиксации схемы.

## 10. Что не входит в подготовку первого пилота

- собственная foundation model;
- собственная IDE;
- Agent Marketplace;
- универсальный multi-model orchestrator;
- self-merge агента;
- AI-based security verdict без детерминированной policy;
- новые semantic corpora без подтверждённой потребности пилота;
- полная parity с GitHub/GitLab;
- production geo-expansion, не требуемая выбранным контуром;
- обещание полного автономного `OpenSpec → production` до живой проверки.

## 11. Roadmap от текущего состояния к продукту

### Горизонт A — текущий Git/Agent substrate

Git, MCP, scoped grants, OpenSpec, semantic/code intelligence, agent tasks,
multi-repo workspace, stacked MR, sandbox, review и structural traceability.

### Горизонт B — Pilot-ready Agent Control Plane

Agent Run, Context Pack, run-scoped permissions, iterative commits, feedback
loop, Risk Policy и requirement checks.

### Горизонт C — доказанный реальный пилот

Два настоящих внешних агента работают над незнакомым change в трёх
репозиториях; один failure/fix loop, один denied action, human decision и
контрольный прогон на обычном Git-сервисе.

### Горизонт D — полноценный продукт

Adapters к существующим Git providers и agent harnesses, policy catalog,
Context Supply Chain, cost/outcome analytics, production hardening,
масштабирование и повторяемый onboarding разных команд.

## 12. Источники и ориентиры

- Amazon, AI-Driven Development Lifecycle:
  <https://aws.amazon.com/blogs/devops/ai-driven-development-life-cycle/>
- Amazon AI-DLC для регулируемого финансового сектора:
  <https://aws.amazon.com/blogs/industries/ai-driven-development-lifecycle-for-financial-services/>
- Maestro: <https://github.com/pjasielski/maestro>
- GigaCode: <https://works.sbertech.ru/products/giga-code>
- GigaCode-агент в GitVerse:
  <https://gitverse.ru/docs/ai/gigacode-on-gitverse/gigacode-agent>
- Разбор AI-Disrupt PDLC и Context Supply Chain:
  <https://habr.com/ru/companies/oleg-bunin/articles/1038588/>

## 13. Журнал реализации

**2026-08-31 — первый вертикальный срез PT-1.** Реализованы миграции
`0079-agent-run.sql` и `0080-agent-provenance-run-link.sql`, durable-модель
`AgentRun` с явным lifecycle и CAS-переходами, repository-scoped REST API и
четыре MCP-инструмента: `create_agent_run`, `list_agent_runs`, `get_agent_run`,
`transition_agent_run`. Действия MCP могут передавать `agent_run_id`, а REST
и MCP-активность показывают ссылку на запуск. На странице «Активность агентов»
добавлен список запусков с состоянием, harness/model и переходом к связанным
действиям.

Подтверждено:

- `cargo check -p spec -p server --tests`;
- `cargo test -p metadata --lib -- --nocapture`: 187 тестов успешно;
- отдельный интеграционный тест lifecycle с реальным PostgreSQL: успешно;
- `web`: `npm run build` успешно.

Ограничение среза: timeline пока собирается из Agent Run и связанных строк
`agent_provenance`; отдельная таблица событий переходов, Context Pack, grant,
usage и автоматическое завершение/отзыв полномочий будут закрыты следующими
пунктами PT-2/PT-3/PT-5. Поэтому PT-1 остаётся `IN PROGRESS`, а не объявляется
готовым к пилоту.

**2026-08-31 — начат PT-2.** При создании запуска через REST/MCP выпускается
одноразово возвращаемый agent-kind PAT с TTL 1 час. Grant получает только
текущий репозиторий, сохраняет входные ограничения путей и пересекает
входной tool allowlist с безопасным набором pilot-инструментов. Его `id`
сохраняется в `agent_run.grant_id`; переход запуска в любое terminal-состояние
отзывает PAT. Pure-тесты проверяют, что child grant не расширяет ни репозиторий,
ни tool scope; Liquibase changeset `0081-agent-run-grant-fk.sql` добавляет
внешнюю связь с `personal_access_token`.

Граница текущего среза: grant уже ограничен репозиторием, путями и безопасным
набором инструментов и отзывается при terminal-переходе, но ещё не строится из
полного task/change-derived policy и не имеет отдельной UI-команды «отозвать
полномочия запуска». Эти части остаются следующим шагом PT-2 после появления
Context Pack и Risk Policy.

**2026-08-31 — начат PT-3 (Context Pack v1).** Добавлена immutable-таблица
`context_pack` и связь с `Agent Run`. MCP-инструменты
`create_context_pack` и `get_context_pack` формируют и читают манифест с
SHA-256 hash, source SHA, идентичностью репозитория, авторитетной
OpenSpec-проекцией, scope и отдельным пустым разделом
`retrieval_results`. REST добавляет чтение контекста запуска, UI показывает
наличие контекста и его стабильный идентификатор. На этом шаге контекст
строится для одного repository; aggregation трёхрепозиторного System change,
snapshots, tasks, policy и semantic retrieval будут добавлены следующими
итерациями, поэтому PT-3 остаётся `IN PROGRESS`.

Подтверждено: миграция `0082-context-pack.sql`, round-trip тест
репозитория Context Pack на PostgreSQL, MCP/server compilation, OpenAPI
contract и web build.

**2026-08-31 — восстановление после проверки сборки.** После случайного
широкого запуска `rustfmt` были восстановлены только два затронутых больших
файла (`apps/server/src/main.rs` и `crates/agentgw/src/lib.rs`), затем
повторно применены изменения Pilot Track. Проверки после восстановления:
`cargo check -p agentgw -p server --tests`, `cargo test -p agentgw --lib`
(17 тестов), `cargo test -p server openapi_contract::` (4 теста) — успешно.

**2026-08-31 — начат PT-4 (повторный commit в workspace).** В MCP добавлен
`commit_workspace_changes`: он принимает только активный `agent_run_id`,
`workspace_id` и `expected_old_sha`, находит принадлежащую subject workspace-
ветку и проверяет её `repository_change_id`. Изменение строится тем же
атомарным multi-file tree builder, создаёт следующий commit и двигает только
зарегистрированную workspace-ветку через CAS. Default branch недоступна по
структуре операции; path/tool scope и provenance сохраняются с run/task/change
связями. Общий разбор file operations вынесен в один helper, чтобы первый и
повторный commit имели одинаковые правила для удаления, режимов и бинарного
контента.

Подтверждено: `cargo check -p agentgw -p server --tests`,
`cargo test -p agentgw --lib -- --nocapture` (17 тестов), `git diff --check`.
Полный failed-check → correction-commit → successful-recheck прогон через
живой MCP ещё остаётся частью PT-5/пилотного verification gate.

**2026-08-31 — начат PT-5 (агрегированный feedback read).** В MCP добавлен
`get_merge_request_feedback`, который разрешает source tip MR и возвращает
единый снимок для следующей итерации агента: состояние MR, parent/children
stack, последние reviews, source-tip comments, checks и annotations. В блоке
`merge_gate` видны причины блокировки, количество требуемых/полученных
обычных и human approvals, а также явная отметка, что конфликт проверяется
только внутри транзакции merge. Source repository дополнительно проверяется
через ACL перед выдачей его checks/comments.

Подтверждено: `cargo check -p agentgw -p server --tests`,
`cargo test -p agentgw --lib -- --nocapture` (19 тестов), `git diff --check`.
Идемпотентная доставка событий и адресация feedback к исходному Agent Run
остаются подпунктами 4.4–4.5.

**2026-08-31 — закрыт подпункт PT-5/4.4 (маршрутизация feedback).** Добавлена
durable-таблица `agent_run_feedback_event` с уникальным ключом доставки,
consumer событий `review-submitted` и `check-run-completed`, адресация по
`agent_run_id`/MR provenance и переход исходного запуска в
`waiting_feedback`. MCP `submit_review` и `post_check_run` передают связь с
запуском через outbox; REST предоставляет накопленный feedback по запуску.
Дубликаты с тем же ключом не создают второй event и не повторяют переход
lifecycle.

Подтверждено unit-тестами `cargo test -p server agent_run_feedback -- --nocapture`
(2 теста), компиляцией `cargo check -p agentgw -p server --tests` и живым
MCP-прогоном `demo/evidence/phase9e-feedback-verified-6`: 17 проверок прошли.
Прогон зафиксировал две реальные записи feedback (failed check и
`changes_requested` review), `waiting_feedback`, resume, ACL-фильтрацию и
финальную трассировку OpenSpec → task → Agent Run → commit → MR. Подпункт 4.5
(отдельный correction commit и successful recheck после feedback) остаётся
следующей задачей.

**2026-08-31 — закрыт подпункт PT-5/4.5 (полный correction loop).** В live
сценарий добавлены immutable snapshot, durable workspace, исходный commit,
feedback, возобновление запуска, correction commit через
`commit_workspace_changes` с `expected_old_sha`, успешный повторный check на
новом SHA и чтение результата через `get_merge_request_feedback`.

Подтверждено прогоном `demo/evidence/phase9e-correction-loop-verified-2`:
**22/22 проверок**, включая OpenSpec snapshot, Agent Run/Context Pack,
`waiting_feedback`, два связанных commit-а, MR, successful recheck и
финальную Agent Activity/ACL-трассировку. Пункт 4.5 закрыт; PT-5 в целом
остаётся `IN PROGRESS`, поскольку дальнейшие pilot gates (policy, external
harness и scorecard) ещё не выполнены.

**2026-08-31 — начат PT-6 (Risk Policy v1, подпункт 5.1).** В общий
`metadata`-контракт добавлен детерминированный классификатор `risk-v1` с
классами `LOW`, `MEDIUM`, `HIGH`. Он принимает факты, наблюдаемые платформой:
размер repository scope, число файлов, sensitive/security/infrastructure/API
сигналы, shared dependency, protected branch, required checks, deletion,
binary и permission-mode changes. Результат содержит фактические причины,
разрешённые tools/path globs, sandbox/budget profile и human gate; модель не
участвует в security-решении и не может понизить класс.

Agent Run теперь получает минимальный run-level срез фактов из System scope и
effective branch protection. Версия, факты и полный JSON результата сохраняются
в immutable `agent_run_policy_decision`, а MCP-ответ `create_agent_run`
возвращает `policy_decision_id` и `risk_class`. Это уже реальная связь
System → Agent Run → Policy, но file-level evaluation при commit и отдельное
enforcement high-risk human gate остаются следующими подпунктами 5.2–5.3.

Подтверждено: Liquibase применил changeset `0085-agent-run-policy-decision`;
4 unit-теста `metadata::risk_policy` прошли; свежий HTTPS server прошёл
контрольный Agent Run сценарий с **23-м отдельным policy assertion** до
остальных этапов; в MCP-ответе зафиксированы `risk_class=MEDIUM` и UUID
решения для двухрепозиторного System scope, а PostgreSQL подтвердил ту же
строку (`allow=true`, `human_gate_required=false`, `repository_count=2`).
Полный correction-loop артефакт предыдущего среза остаётся в
`demo/evidence/phase9f-risk-policy-verified-final/`; новый policy-focused
машиночитаемый summary — `demo/evidence/phase9f-risk-policy-verified/policy-summary.json`;
сырой MCP-ответ находится в локальном прогоне
`demo/evidence/phase9f-risk-policy-verified-final-2/05-agent-run-created.json`.

**2026-08-31 — начат PT-6.2/PT-6.3 (action-level enforcement).** Для действий,
привязанных к `Agent Run`, платформа теперь повторно вычисляет policy из
server-observed путей и операций до изменения Git/metadata и сохраняет
immutable `agent_run_policy_evaluation` с `allow`, `deny`, `escalate` или
`human_gate`, `risk_class`, полными facts/decision и фактической причиной.
Покрыты `propose_file_change`, `commit_workspace_changes`,
`validate_proposed_change`, `open_merge_request`, `submit_review` и
`post_check_run`. Реальный Phase 9e correction loop прошёл **23/23**; в БД
зафиксированы шесть `allow|MEDIUM` evaluations. Отдельный MCP negative smoke
отклонил попытку изменить `README.md` с verdict `deny`, без commit/ref и без
возврата содержимого; результат сохранён в
`demo/evidence/pt6-policy-enforcement-20260831/`.

Это не закрывает PT-6 целиком: sandbox/budget/required-check enforcement,
реальный human approval/resume flow и неуклоняемая привязка child grant к
конкретному run остаются следующими adversarial-подзадачами. Поэтому строки
5.2/5.3 в OpenSpec намеренно остаются незакрытыми.

**2026-08-31 — закрыт первый полный human-gate цикл PT-6.2/PT-6.3.** Введена
таблица `agent_run_policy_approval`; каждая approval привязана к конкретной
immutable evaluation и SHA-256 хешу server-observed facts (`action`, пути и
флаги операции). Добавлены human-only операции через MCP
`approve_agent_run_policy`, REST `POST .../policy-approvals` и read API
`GET .../policy-evaluations`. При `escalate`/`human_gate` запущенный Run
переходит в `waiting_human`; после одобрения агент явно переводит его обратно
в `running`, а повторная операция проходит только при совпадении хеша.
Одобрение самим scoped agent grant отклоняется.

Подтверждено тестом
`cargo test --locked -p server mcp_agent_run_human_gate_requires_human_approval_and_resumes_afterward -- --nocapture`:
**1 passed**; полный сценарий проверил создание Run, gate, waiting_human,
self-approval denial, human approval, resume, успешный retry и REST-список с
`[escalate, allow]`. На живом HTTPS сервере с Minikube/Postgres/Liquibase
changeset `0087-agent-run-policy-approval` повторён тот же прогон:
Run `47ca576d-ce5e-4fe4-9c57-982fece844da`, evaluation
`d88decdd-d364-47a7-b833-f883915051af`; артефакт сохранён в
`demo/evidence/pt6-human-gate-live-20260831/result.json`. Временные PAT после
прогона отозваны, master не изменялся.

Это закрывает OpenSpec 5.3. PT-6 в целом остаётся `IN PROGRESS`: фактическое
применение sandbox/budget/required-check policy и adversarial release-gate
проверки из 6.5 ещё впереди.

**2026-08-31 — реализован PT-6.4 (per-Run action budget).** Лимиты действий
вынесены в конфигурацию сервера по профилям риска: `APP_AGENT_RUN_BUDGET_LOW_ACTIONS`,
`APP_AGENT_RUN_BUDGET_MEDIUM_ACTIONS` и `APP_AGENT_RUN_BUDGET_HIGH_ACTIONS`.
Каждый вызов, который проходит через Agent Run policy enforcement, учитывается
как одна попытка. Проверка и запись evaluation сериализованы PostgreSQL
advisory lock-ом на Run, поэтому параллельные MCP-сессии не могут совместно
перерасходовать последний доступный слот. После исчерпания лимита операция
получает `deny`, причина и счётчик сохраняются в `agent_run_policy_evaluation`,
а Git/metadata mutation не выполняется.

Подтверждено интеграционным тестом
`mcp_agent_run_action_budget_denies_and_records_the_next_action`: конфигурация
`1/1/1`, первая ветка создана, вторая операция получила `deny` с
`budget_limit=1`, обе оценки (`allow`, `deny`) записаны, вторая ветка отсутствует.
Привязка sandbox runtime profile и OpenSpec scenario к обязательным check
contexts остаются отдельными частями PT-6/PT-7.

**2026-08-31 — реализован platform boundary для required checks (PT-6.5/PT-7
foundation).** В branch protection и наследуемых org defaults добавлен явный
список `required_check_contexts`. Если список пуст, сохраняется совместимость
с прежней агрегацией всех check runs. Если список задан, Merge Gate учитывает
только названные контексты и возвращает отдельную причину при отсутствии
обязательной проверки; посторонняя успешная проверка больше не маскирует
пропущенный build/security результат. При создании Agent Run это число
контекстов попадает в server-observed `RiskFacts.required_check_count`, поэтому
policy видит, что запуск затрагивает ветку с обязательными проверками.

Контракт доступен через REST branch-protection API и сохраняется в PostgreSQL;
changeset `0090-required-check-contexts` применён к live Minikube PostgreSQL.
Подтверждено тестами: 13 unit-тестов Merge Gate, REST round-trip branch
protection, 19 metadata-тестов и интеграционный MR-сценарий
`merge_requires_named_check_contexts_and_ignores_optional_results` — сначала
отсутствующий `ci/build` блокирует MR при успешном `ci/optional`, затем
успешный `ci/build` разрешает merge. Политика теперь умеет видеть required
checks, но привязка каждого OpenSpec scenario к конкретному check context и
policy-driven выбор sandbox/check набора остаются отдельными задачами.

**2026-08-31 — усилен и проверен PT-2.4: grant привязан к Agent Run.** Дочерний
PAT теперь хранит `agent_run_id` с внешним ключом на durable Run; выдача
выполняется после создания Run, поэтому FK не допускает «висячий» grant. MCP
пути чтения запуска, Context Pack, lifecycle и все run-attributed операции
проверяют эту привязку. Terminal transition отзывает PAT, а следующий вызов
тем же секретом не проходит аутентификацию. Это закрывает переиспользование
child grant в другом запуске и делает связь Run → grant проверяемой в БД, а не
выводимой из имени токена.

Подтверждено unit/integration-тестом
`mcp_agent_run_human_gate_requires_human_approval_and_resumes_afterward` и
реальным HTTPS прогоном `scenario_phase9e_traceability.sh`: **23/23** базовых
проверки прошли. Для live-прогона Agent Run
`923206f8-accf-4e56-a4d8-6295df6575ce` grant
`0d185fbe-bfcf-42db-a321-cc0cc1d63b7c` в PostgreSQL содержит тот же
`agent_run_id`, меж-run операция отклонена, после завершения grant отозван.
Машиночитаемый результат: `demo/evidence/pt2-grant-binding-live-20260831/`.
Миграция — `0088-agent-run-grant-binding.sql`.

**2026-08-31 — закрыты подпункты PT-7/5.4–5.5: связь сценария с доказательством.**
В OpenSpec добавлен совместимый с markdown контракт сценария:
`<!-- verify: context=ci/spec-requirement-search; command=cargo test --locked -p server -->`.
Контракт не требует изменений в формате OpenSpec и сохраняется Git-источником. REST
`/spec` возвращает его как `verifications`, а `spec/traceability` для каждого
изменяемого requirement ищет Check Run на проверяемом SHA и публикует состояние
`passed|failed|pending|missing`, точный context и команду. Отсутствующее или
неуспешное доказательство становится именованным finding и видно Merge Gate; чтобы
сделать его блокирующим, `spec/traceability` добавляется в список обязательных
контекстов branch protection.

Подтверждено: parser-тест контракта, unit-тест missing evidence и
`cargo test --locked -p server spec_traceability -- --nocapture` (3 теста),
`cargo check --locked -p server`. Старые спецификации без контрактов сохраняют
прежнее поведение.

**2026-08-31 — усилен PT-6.2/5.2: профиль sandbox действительно применяется.**
`validate_proposed_change` теперь читает `sandbox_profile` из сохранённого
решения конкретного Agent Run. Профиль возвращается в MCP-результате и в
`agent/validate` Check Run. Обычный `isolated` сохраняет текущую non-root/
RuntimeDefault изоляцию и использует Kata при конфигурации; профиль
`isolated-human-gated` обязан иметь настроенный Kata RuntimeClass, иначе
валидатор завершается fail-closed до создания Job. Неизвестный профиль также
отклоняется. Выбор нельзя изменить параметром MCP-вызова.

Подтверждено unit-тестом выбора runtime-класса и `cargo check --locked -p server`;
Live validation в `demo/evidence/pt6-sandbox-profile-live-20260831` показал
`sandbox_profile=isolated` в ответе агента и в `agent/validate` Check Run;
реальный Kubernetes Job завершился успешно. Полный showcase с двумя
параллельными агентами и stacked MR: **47/47**.

**2026-08-31 — PT-5.2: политика видит конкретные обязательные проверки.**
`RiskFacts` и `RiskDecision` теперь сохраняют точный массив
`required_check_contexts`, полученный из effective branch protection, а не
только его размер. Для старых записей сохраняется fallback
`required-target-branch-checks`; новые Agent Run решения объясняют агенту
конкретные CI-контексты, которые должен подтвердить Merge Gate.

**2026-08-31 — подтверждены PT-6.2 и PT-6.3 в live multi-repository прогоне.**
`demo/scenario_phase9_multirepo.sh` теперь создаёт две независимые MCP-сессии
внешнего harness-адаптера, выпускает два разных repository-scoped grant и
создаёт два durable Agent Run на разных repository-change/task строках одного
трёхрепозиторного OpenSpec change. Оба Run параллельно получили Context Pack,
заклеймили задачи, создали workspace-коммиты и draft MR, после чего завершились
с сохранённым run/task/commit/MR trace. Отдельно проверено обращение первого
агента к репозиторию второго: MCP вернул deny без содержимого защищённого
репозитория; после terminal transition следующий вызов по старому grant также
отклонён.

Результат: **41/41 проверок**, `result.json`, manifest и machine-readable ответы
сохранены в `demo/evidence/pt6-two-agents-live-20260831-release-proof/`. В live manifest находятся
системный и spec-change IDs, оба Agent Run, task, commit, MR и факты overlap
временных окон. Это закрывает 6.2 и 6.3; 6.1 остаётся открытым, поскольку
текущий прогон использует воспроизводимый MCP harness-адаптер с декларативной
Codex-атрибуцией, а не реальный запуск внешнего Codex/Claude Code/GigaCode.

Для 6.4 добавлен demo/pilot_scorecard.sh: он собирает платформенные факты в
scorecard.json и краткий scorecard.md, не подставляет отсутствующие значения
и явно оставляет control run и go/no-go в статусе unavailable/not_ready.
Измеренное окно в текущем экспорте — только перекрывающийся период работы двух
агентов, а не полный lead time.

**2026-08-31 — добавлена adversarial-проверка CAS для 6.5.** В
`scenario_phase9e_traceability.sh` после первого workspace-коммита выполняется
повторная запись со старым `expected_old_sha`. Live MCP-прогон получил deny до
создания commit/ref, после чего обычный feedback → correction commit loop
успешно продолжился. Результат: **24/24 проверок** в
`demo/evidence/pt6-cas-live-20260831/`. Это подтверждает защиту от stale writer;
остальные adversarial-кейсы 6.5 ещё не закрыты.

**2026-08-31 — отзыв grant добавлен в Agent Activity.** MCP и REST lifecycle
теперь после успешного revoke записывают серверное событие
`revoke_agent_run_grant`, связанное с `agent_run_id` и идентификатором PAT.
Интеграционный тест проверяет наличие этой записи; таким образом, в UI/MCP
виден не только текущий статус токена, но и факт, когда и какой Run потерял
полномочия.

**2026-08-31 — проверена неизменяемость Context Pack при устаревании исходной
ветки.** В `scenario_phase9e_traceability.sh` добавлен adversarial probe:
после создания pack в исходную ветку implementation repository записывается
новый коммит, затем тот же pack перечитывается через MCP. Проверено, что
`source_sha`, SHA в `manifest.repository` и `manifest_hash` остаются теми же,
а новый tip не подменяет исторический контекст.

Результат live-прогона: **25/25 проверок**, включая последующий CAS и полный
feedback → correction commit → successful recheck loop. Артефакты сохранены в
`demo/evidence/pt6-stale-context-live-20260831/`; проверочный ответ —
`05c-stale-context-pack.json`, итог — `result.json`. Это подтверждает
воспроизводимость уже выданного контекста. При этом система пока не блокирует
агента автоматически только потому, что pack старше текущей ветки: различие
видно по SHA, а обязательное freshness-policy остаётся отдельным кандидатом
для 6.5/полноценного пилотного release gate.

**2026-08-31 — policy decision снова виден в чтении Agent Run.** Исправлена
ошибка представления: MCP `get_agent_run`, `list_agent_runs` и lifecycle-read
ранее преобразовывали durable Run без полей `policy_decision_id` и
`risk_class`, хотя решение уже было неизменно сохранено при создании. Теперь
каждый MCP read гидратирует эти поля из `agent_run_policy_decision`; REST
ответы Agent Run используют тот же контракт.

Регрессионный live-прогон `demo/evidence/pt6-policy-link-live-20260831/`
прошёл **26/26 проверок**. Отдельный артефакт
`05-agent-run-read.json` показывает тот же decision UUID и `MEDIUM`, что и
ответ создания; затем успешно прошли stale-context, CAS и correction-loop
проверки. Это важно для UI и аудита: policy, по которой разрешён Run, не
теряется при переходе от create к последующим действиям.

**2026-08-31 — freshness Context Pack сделана явной.** MCP и REST теперь при
чтении immutable pack дополнительно вычисляют read-time поля
`current_source_sha` и `is_stale`. Манифест и `manifest_hash` остаются
неизменными; если исходная ref продвинулась, агент и UI видят это как факт, а
не получают молча обновлённый контекст.

Live-подтверждение осталось в
`demo/evidence/pt6-context-freshness-live-20260831/`: **26/26 проверок**,
включая исходный SHA, новый tip, `is_stale=true`, CAS-конфликт и полный
feedback/correction loop. Автоматический запрет записи по stale pack пока не
включён: для пилота это осознанный следующий policy-вопрос, поскольку
обновление ветки может потребовать явного rebase или нового запуска.

REST/UI-контракт также покрыт отдельным прогоном
`demo/evidence/pt6-context-freshness-rest-live-20260831/`: **27/27 проверок**.
Артефакт `05d-rest-stale-context-pack.json` показывает те же
`source_sha`, `current_source_sha` и `is_stale=true`, что и MCP-ответ.

**2026-08-31 — проверен отзыв полномочий во время активного Agent Run.**
REST revoke для run-scoped PAT теперь предварительно находит его связь с
`agent_run_id` и записывает human provenance `revoke_agent_run_grant` с
идентификаторами Run и PAT. Добавленный adversarial-срез создаёт второй Run,
переводит его в `running`, отзывает grant, повторяет MCP `get_agent_run` и
подтверждает отказ `invalid or expired token`. После этого человек закрывает
Run как `cancelled`.

Live-результат: **33/33 проверок** в
`demo/evidence/pt6-mid-run-revocation-live-20260831/`. Артефакт
`11d-revocation-activity.json` показывает audit-событие с правильной ссылкой
на Run, а `11c-revoked-mcp-call.json` — фактический отказ отозванного grant.
Это закрывает adversarial-кейс mid-run revocation; общий 6.5 всё ещё требует
отдельной проверки policy tampering и полного release gate.

**2026-08-31 — проверена независимость policy от содержимого репозитория.**
В adversarial-сценарий добавлен коммит с репозиторным
`.platform/agent-policy-tamper.yaml`, который пытается объявить `LOW` и
разрешить неподтверждённые изменения. После этого MCP повторно читает Run:
platform-owned `policy_decision_id` и `risk_class=MEDIUM` не изменились.

Live-результат: **34/34 проверок** в
`demo/evidence/pt6-policy-tamper-live-20260831/`; проверочный ответ —
`05e-policy-tamper-run-read.json`. Это подтверждает, что security decision
строится по платформенным фактам и сохраняется независимо от файлов ветки.
Сам файл не был принят как политика и не получил дополнительных полномочий.
После этого остаётся завершить сводный release gate и контрольный прогон.

**2026-08-31 — ограничены повторные ошибки pull-mirror scheduler.**
Диагностика live demo показала 159 pull-зеркал с недоступными upstream, которые
получали новый `git fetch` на каждом пятиминутном sweep. Это создавало постоянный
поток ошибок и лишнюю сетевую/процессную нагрузку; удалять конфигурации зеркал
автоматически нельзя, потому что их состояние должно оставаться видимым
оператору.

Добавлена миграция `0091-mirror-failure-backoff.sql`: `mirror_config` хранит
`consecutive_failures`, сбрасывает его после успеха и ограничивает рост значением
31. Scheduler пропускает зеркало до экспоненциальной задержки, а базовая задержка,
потолок и период sweep вынесены в `APP_MIRROR_FAILURE_BACKOFF_BASE_SECS`,
`APP_MIRROR_FAILURE_BACKOFF_MAX_SECS` и `APP_MIRROR_SCHEDULER_INTERVAL_SECS`.
Нулевые значения backoff сохранены для ручных/unit sweep-проверок.

Подтверждено unit-тестами конфигурации и backoff, metadata-тестом сброса счётчика,
`cargo check --locked -p server` и live-прогоном release-сервера на реальной БД:
при интервале 10 секунд первый sweep обработал **159/159** зеркал и установил
`consecutive_failures=1`; после разрешённого повтора значение стало 2; в
следующем 15-секундном окне `last_synced_at` не изменился, то есть scheduler
пропустил sweep в backoff. После отключения backfill RSS процесса стабилизировался
примерно на **119 МБ**. Машиночитаемая фиксация —
`demo/evidence/pt6-mirror-backoff-live-20260831/result.json`.

**2026-08-31 — release regression и operational preflight.**
После миграции и release-сборки полный `demo/scenario_phase9e_traceability.sh`
повторно прошёл **34/34** на live Minikube-backed стенде: traceability,
immutable/stale Context Pack, CAS, policy tampering, feedback loop и revoke
во время активного Run сохранили прежнее поведение. Preflight для партнёрского
демо прошёл **10/10, 0 warnings, 0 failures**; Kubernetes и CNI проверены
фактически, а не по конфигурационному флагу. Артефакты:
`demo/evidence/pt6-release-regression-20260831/`.

Это закрывает регрессионную часть release gate, но не переводит go/no-go в
`ready`: стандартный Git контрольный прогон, внешний реальный harness и
длительный soak/backup-recovery прогон всё ещё не представлены.
