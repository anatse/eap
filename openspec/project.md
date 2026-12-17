# Проект: Enterprise Git Platform

Единый вход для людей и агентов. Отсюда видно, что уже принято, что в работе,
в каком порядке это делается и какие решения ждут человека.

## Курс: доставка с доказательством

Принят 2026-11-12, change [`proof-driven-delivery`](./changes/proof-driven-delivery/design.md)
(решения PDD-D1…D18). Этот раздел — выжимка; нормативен `design.md`.

**Тезис.** Платформа ведёт продуктовое изменение от намерения до развёртывания в контурах
заказчика. Каждый переход разрешает детерминированное доказательство, а работу стадий выполняют
слабые модели в закрытом контуре.

**Метрика.** Сквозная: доля намерений, дошедших до развёртывания в целевом контуре без участия
человека вне объявленных гейтов, и стоимость одного такого намерения. Для стадии `coding` — пара
чисел на регресс-наборе: доля задач, дошедших до принятого результата без человека, и стоимость
принятого результата (REQ-MAR-010). Базовой линии пока нет; её измеряет P0.

**Не-цели.** Универсальный харнесс для сильных моделей; развитие git-хостинга (регион,
отказоустойчивость); «кабина» ручного управления агентами; долгосрочная память и граф знаний;
собственный движок развёртывания; внешние многоагентные backend'ы. Не-цель значит «не сейчас и не
за счёт метрики»; вернуть её можно новым решением с фактом.

**Правила.**

- *Правило отсечения.* Change живёт, если двигает метрику или снимает названный блокер к ней.
  Proposal называет, какое число двигает и как это измерят.
- *Сначала нить, потом глубина.* Сквозной путь строится тонким; глубина — только в стадии,
  которую воронка показала узким местом.
- *Лимит.* Одновременно в работе не больше четырёх change'ей **плана** (P, L, V). Change'и
  «достроить дыры» и «продолжить» из таблиц ниже в лимит не входят (решение пользователя
  2026-11-12).
- *Архивация без задержки.* Построенное поведение не живёт вне `openspec/specs/`.
- *Измерение до и после.* Один живой прогон доказывает механику, а не пользу.
- *Условие пересмотра.* Не сдвинулась метрика к сроку — пересматривается тезис, а не растёт число
  change'ей.

### План

Три линии. P углубляет `coding` (сейчас узкое место), L встраивает процесс и тянет нить от
намерения до развёртывания, V строит проверку и решение о продвижении. Первая четвёрка: P0, L0,
P1, V0.

| № | Change (рабочее имя) | Что даёт | Состояние |
|---|---|---|---|
| P0 | `delivery-benchmark` | Регресс-набор, база обоих чисел метрики | базовая линия получена 2026-11-19, задача 4.2 в работе |

Базовая линия `delivery-benchmark` v1 (прогон C, `deepseek-v4-flash`, профиль v70): 0 принятых испытаний из 24. Расход составил не менее 276,72 credit, поскольку у 30 из 60 запусков отсутствует отчёт о стоимости. Стоимость принятого результата не определена. Три поля конфигурации остались непроверенными: `process_definition_version`, `set_version`, `tool_list_hash`. Прогоны A и B исключены из базовой линии из-за проблем стенда. [Отчёт прогона](changes/delivery-benchmark/evidence/4.1-baseline-v1.md).

По ранее принятому PDD-D19 критерий пересмотра через четыре недели при нулевой базе — не менее 3 принятых испытаний из 24 на двух или более разных задачах. Пользователь утвердил этот порог как цель первого цикла PDD-D14 2026-11-19. Потолок первого прогона — 600 credit. Потолок стоимости принятого результата определяется после прогона с принятыми результатами и полным учётом расхода. [Решения PDD-D14 и PDD-D19](changes/proof-driven-delivery/design.md).
| P1 | `scenario-evidence-contract` | Доказательство задаёт задача, а не модель; проверка до первого вызова модели | в работе: REQ-SEC-001…004 и REQ-ACI-039 (из `managed-retry-handoff`), 8 задач; после P0 |
| P2 | `strong-model-upfront` | Одна консультация сильной модели в начале `write_test` | не создан, после P0–P1 |
| P3 | `parallel-first-round` | Параллельные первые попытки, судья детерминирован | не создан, после P0–P1 |
| P4 | `dispatch-explain` | Ответ «что выберется и почему не запустится» | не создан, после P0–P1 |
| P5 | `replaceable-hosting` | SPI git-хостинга; сначала design и spike | не создан, после P0–P2 |
| L0 | `process-as-spine` | Процесс — путь работы на всех трёх путях исполнения | в работе: REQ-PAS-001…005, 8 задач, принят 2026-11-12; первая — инвентаризация обходов |
| L1 | `lifecycle-thread` | Сквозной прогон от намерения до приёмки | не создан, после L0 |
| L2 | `contour-deployment` | Стадии развёртывания, контур — объявленный ресурс | не создан, после L1 |
| V0 | `verification-crew` | Проверяющие агенты, допуск по набору с внесёнными дефектами | в работе: REQ-VCR-001…005, 9 задач, первая — набор допуска; после P0 |
| V1 | `promotion-gate` | Переход требует пакета и рекомендации группы | не создан, после V0 и L2 |

Первая четвёрка заведена 2026-11-12 (задачи 3.1–3.4 курса); лимит четырёх change'ей плана
занят. Следующий change плана заводится только после архивации одного из четырёх.

Порядок: P0 и L0 параллельно и первыми; V0 сразу после P0; L2 после L1; V1 после V0 и L2.
Гигиена рядом, не change плана: гейт архивации, генерация таблиц этого файла из платформы.

### Change'и в работе

Каталоги `openspec/changes/` на 2026-11-12, кроме `archive/` и самого `proof-driven-delivery`.
Соответствие таблиц каталогу проверяется при каждой правке этого файла.

**Продолжить (6)** — служат метрике или входят в план; состояние задач смотреть на платформе
(`list_change_tasks`), а не по флажкам `tasks.md`.

| Change | Роль в курсе |
|---|---|
| `context-ab-eval` | Стенд и оценщик метрики; основа P0 |
| `managed-agent-operability` | 6.10 — определение стоимости принятого результата; 2.2 — основа P4; 3.2 и 8.1 заморожены внутри change'а |
| `managed-retry-handoff` | Сужен (PDD-D16): остаются 1.x, 2.1, 2.2, 3.1, 4.1, 5.x; REQ-ACI-039 уходит в P1 |
| `write-test-stubs` | Построено; живой прогон переносится в P0, затем архив |
| `ai-product-lifecycle-workbench` | Каркас цикла, основа L0; внешние backend'ы (4.8, 5.2, 5.3) заморожены внутри change'а |
| `mvp-ai-programming-path` | 7.1 — замер воронки L1; 4.5 — часть L0 |

**Достроить и заархивировать** — построено, кроме названной дыры. Вне лимита четырёх.

| Change | Дыра |
|---|---|
| `model-deployment-token-budget` | 5.3 документация |
| `repo-agent-run-action-budget` | 1.4 документация и сквозной тест (старт 2026-11-24) |
| `agent-run-action-scoped-protection` | оставшаяся задача 3.1 |
| `evidence-confirmation-without-row` | оставшаяся задача |

**Заморожено (13)** — концепции не противоречит, но не сейчас. Открытые задачи отменены
(`evidence/2.4-cancelled-tasks.md`). Возврат только по названному условию.

| Change | Условие возврата |
|---|---|
| `intra-region-redundancy` | Требование заказчика к SLO хостинга (PDD-D2) |
| `trustworthy-read-region` | То же |
| `repository-home-region` | То же |
| `intent-traceability` | В составе L1, когда нить дойдёт до связи намерения с результатом |
| `durable-validation-runtime` | В составе V0, когда проверяющим понадобятся долгие прогоны |
| `agent-profiles-and-access` | Пилот у заказчика |
| `agent-authored-proposal` | Воронка L1 покажет стадию `specification` узким местом |
| `propose-role-quality` | Вместе с `agent-authored-proposal` |
| `model-provider-admin` | Допуск роли `propose` понадобится на пути «задача → MR» |
| `explorer-answer-shows-model` | Малый; можно отдать слабой модели как задачу набора P0 |
| `public-dialogs` | Диалоги войдут в путь метрики |
| `task-webhooks` | Заказчику понадобятся исходящие события |
| `build-log-console` | Журнал сборки станет блокером метрики |

Change `iam-proxy` заархивирован 2026-12-07 ([`archive/2026-12-07-iam-proxy`](changes/archive/2026-12-07-iam-proxy/proposal.md)); дельта REQ-AUTH-001…004 слита в `specs/browser-session-bff` (capability `browser-session-bff`): браузер не получает access token — OIDC-поток и хранение токенов на стороне IAM-шлюза (oauth2-proxy, реализация заменяема — контракт BFF), идентичность — из `GET /me`, машинные клиенты (MCP, PAT, git) ходят на `:8080` напрямую. Прочее: клиент Keycloak `platform-bff`, клиент `platform-web` остаётся e2e-only; состав-бандл docker-compose.demo.yml шлюз пока не содержит (follow-up).

Change `explore-answer-quality` заархивирован 2026-12-05 ([`archive/2026-12-05-explore-answer-quality`](changes/archive/2026-12-05-explore-answer-quality/proposal.md)); дельта REQ-EAQ-001…005 слита в `specs/explore-answer-quality`. Explore читает найденное требование через `get_requirement` и засчитывает его источником; ответ с выдуманным ключом получает ровно один повторный ход; карточки инструментов несут подсказки «когда вызывать / когда нет», а порядок идёт от общего к узкому. Доказательство входа модели — `the_explore_input_is_the_platform_cards_with_hints_in_the_offered_order` плюс `worker::explore::tests` (91) и `tool_skills::tests` (7).

Заархивированы 2026-11-12 в рамках курса: `architecture-v2` (дорожная карта Ф6–Ф9 заменена
планом, PDD-D17), `managed-agent-execution` и `architecture-driven-dev-verification` (без
непостроенных REQ-MAE-002, REQ-MAE-009, REQ-ADV-007; см. `unbuilt-requirements.md` в архиве) и
ещё 14 построенных change'ей. Отозваны и перенесены в архив без слияния дельты:
`openrouter-propose-reliability`, `audit-improvements`, `conversation-full-log`,
`build-identity-smoke`. Раньше, 2026-09-09/10, архивированы `align-openspec-with-upstream`
(без слияния: менял конвенции), `add-working-agreement-tool`, `agent-writes-carry-their-trace` и
другие; подробности — в `archive/`.

## Как здесь работают

**Нормативная форма — capability
[`agent-working-agreement`](./specs/agent-working-agreement/spec.md)**
(REQ-AWA-001…010). Она и только она — источник правды о том, как здесь ведётся
работа: доступна агентам через `list_capabilities` и `get_requirement`, на неё
можно сослаться по идентификатору в ревью и в трассировке изменения.

Повествовательная форма того же соглашения — рассуждение, история и то, какой
ошибкой заработано каждое правило:

- **[`self-ident.md`](./self-ident.md)** — роль, порядок чтения при старте
  сессии, журнал изменений соглашения. Читается первым.
- **[`IMPLEMENTATION_PRINCIPLES.md`](./IMPLEMENTATION_PRINCIPLES.md)** —
  развёрнутые правила с нумерацией разделов, на которую ссылается код
  (`§4a`, `§4b` и прочие ~40 ссылок в комментариях).

Оба файла раньше лежали в корне репозитория; они перенесены сюда, чтобы
принципы, спецификации и задачи имели один вход. В корне остались указатели.

**Выбор модели** (`self-ident.md`, раздел «Model selection»): по самой трудной
под-задаче, а не по среднему объёму. Задача часто состоит из двух моделей —
развилку решает Opus, называет вслух и записывает в `design.md`, после чего
реализация продолжается на Sonnet.

## Где что лежит

| Каталог | Что это |
|---|---|
| `openspec/specs/<capability>/spec.md` | **Принятая правда.** Требования capability, которые уже построены и приняты |
| `openspec/changes/<change>/` | **Работа в процессе.** Предложение (`proposal.md`), решения (`design.md`), задачи (`tasks.md`), дельта требований (`specs/<capability>/spec.md`) |
| `openspec/changes/archive/` | Завершённые change'ы; их дельта слита в `specs/` |
| `openspec/config.yaml` | `context` — инжектируется во все артефакты; `rules` — ограничения по типам артефактов |

**Правило архивации:** change архивируется сразу, когда все его задачи на платформе
закрыты с доказательством (флажки `tasks.md` не доказательство) — дельта сливается в `openspec/specs/<capability>/spec.md`, каталог
переезжает в `archive/<дата>-<имя>/`. Пока change не заархивирован, его
требования не являются принятой правдой.

## Координация между change'ами

OpenSpec не имеет собственного механизма для порядка между change'ами: каждый
change самодостаточен. Порядок фиксируется в двух местах, и оба обязательны —
в `proposal.md` (раздел Impact, «опирается на …») и в преамбуле `tasks.md`
затронутых change'ов. **Этот файл — единственная сводная картина.**

### AI-PSLC — предложение на I–II кварталы 2027 года

[Входящий пакет совета](../docs/ai-pslc/README.md) и [проект контрактов](./changes/ai-pslc-integration/proposal.md)
описывают испытание на одном стенде. Первый опыт использует фиксированный профиль.
С adaptive-agent-execution согласуем учёт расходов, выбор модели проверяем позднее.
Запуск зависит от решения совета, выбора сервиса и подтверждения ресурсов.

### Адаптивное исполнение задач — проект от 2026-12-16

[adaptive-agent-execution](./changes/adaptive-agent-execution/proposal.md) объединяет
контекстные скиллы, идентичность, статистику, выбор профиля и делегирование.
Сначала атрибуция и измерения, затем рекомендации без влияния на запуск.
Интеграция продуктовой стадии зависит от принятия REQ-PLW-023.
[Открытые решения](./changes/adaptive-agent-execution/design.md#5-решения-до-автоматического-режима)
касаются качества, бюджета и условий вызова планировщика.

### Принятые capability

| Capability | Требований | Откуда |
|---|---|---|
| `acceptance-scenario-execution` | 3 | ранее принятая capability |
| `agent-branch-update` | 3 | архив `propose-onto-existing-branch` (2026-11-12) |
| `agent-coding-iteration` | 29 | архивы `model-limit-continuation` (REQ-ACI-025…030), `agent-coding-iteration` и `write-test-visibility` (2026-11-12); REQ-ACI-006 и 007 не построены и в спеку не слиты |
| `agent-execution-policy` | 9 | архивы `monorepo-agent-path-policy` и `agent-task-orchestration` (2026-11-12) |
| `agent-native-sdd` | 38 | архив (6 change'ов) |
| `agent-observability` | 3 | ранее принятая capability |
| `agent-run-journal` | 7 | архив `agent-images-and-run-journal` (REQ-ARJ-001…006, 009) |
| `agent-run-liveness` | 2 | архив `stale-created-runs` (REQ-SCR-001…002) |
| `agent-runtime` | 3 | архив `agent-runtime` (REQ-ART-001…003) |
| `agent-runtime-images` | 9 | архив `agent-images-and-run-journal` (REQ-ARI-001…007), `registry-pull-secret` (REQ-ARI-008), `registry-bearer-auth` (REQ-ARI-009) и `registry-auth-followups` (уточнения REQ-ARI-008 и 009) |
| `agent-task-history` | 2 | архив `agent-images-and-run-journal` (REQ-ATH-001…002) |
| `agent-tool-skills` | 5 | архив `agent-tool-skills` (2026-11-12) |
| `agent-work-continuity` | 10 | архив `agent-work-continuity` (2026-11-12) |
| `agent-working-agreement` | 10 | правила работы в нормативной форме |
| `architecture-driven-dev-verification` | 7 | архив `architecture-driven-dev-verification` (2026-11-12); REQ-ADV-007 не построен и в спеку не слит |
| `cancelled-task-reopen` | 3 | архив `reopen-cancelled-task` (REQ-RCT-001…003) |
| `candidate-aware-merge-gate` | 9 | архивы `2026-12-10-candidate-aware-merge-gate` (REQ-CAG-001…008) и `2026-12-12-cag-stage-b-acceptance` (REQ-CAG-010) |
| `change-set-orchestration` | 4 | архив `multi-repo-orchestration` (REQ-MRO-001…004) |
| `code-review` | 13 | архивы `mr-mergeability-status` и `review-work-items` (2026-11-12) |
| `condition-to-requires` | 5 | архивы `condition-to-requires` (REQ-CTR-007…009) и `checks-by-check-runs` (REQ-CTR-010, 011; REQ-CTR-007 изменён) |
| `context-fabric` | 6 | архивы `context-fabric` и `locate-economy` (2026-11-12) |
| `conversation-dialogue` | 5 | архив `conversation-dialogue` (2026-11-12) |
| `engineering-change` | 4 | архив `engineering-change` (REQ-ENC-001…004) |
| `evidence-gated-transitions` | 3 | архив `evidence-gated-transitions` (REQ-EGT-001…003) |
| `evidence-graph` | 5 | архив `evidence-graph` (REQ-EVG-001…005) |
| `evidence-human-kinds` | 3 | ранее принятая capability |
| `evidence-producers` | 4 | архив `evidence-producers` (REQ-EVP-001…004; REQ-EVP-003 изменён архивом `review-approval-covers-ancestors` 2026-10-30: одно одобрение головы MR закрывает `review_approved` и на её предках) |
| `explore-nudge-after-failed-call` | 1 | архив `explore-nudge-after-failed-call` (2026-11-12) |
| `explore-repeat-and-history-hygiene` | 2 | архив `explore-repeat-and-history-hygiene` (2026-11-12) |
| `explore-small-model-resilience` | 3 | архив `explore-small-model-resilience` (2026-11-12) |
| `harness-token-economy` | 5 | архив `harness-token-economy` (REQ-HTE-001…005) |
| `lifecycle-test` | 3 | архив `lifecycle-test` (REQ-LCT-001…003) |
| `managed-agent-execution` | 7 | архив `managed-agent-execution` (2026-11-12); REQ-MAE-002 и REQ-MAE-009 не построены и в спеку не слиты |
| `model-catalog-lifecycle` | 4 | архив `model-catalog-cleanup` (REQ-MCC-001…004) |
| `model-catalog-selfservice` | 6 | архив `model-catalog-selfservice` (REQ-MCS-001…006) |
| `model-gateway` | 10 | архив `model-gateway` (REQ-MGW-001…010) |
| `model-skill-binding` | 4 | архив `model-skill-binding` (2026-11-12) |
| `operational-resource-efficiency` | 11 | архив (3 change'а) |
| `pilot-execution` | 6 | архив `pilot-ready-agent-control-plane` |
| `question-status` | 3 | архив `question-status` (2026-11-12) |
| `release-why-allowed` | 5 | архив `release-why-allowed` (REQ-RWA-001…005) |
| `repository-build-tasks` | 6 | архив `repository-native-build-tasks` (REQ-RBT-001…006) |
| `scheduled-task-start` | 6 | архив `scheduled-task-start` (REQ-STS-001…006) |
| `skill-sets` | 4 | архив `skill-sets` (2026-11-12) |
| `spec-reading-view` | 8 | архив `spec-reading-view` (2026-11-12) |
| `stats-dashboard` | 8 | архив `stats-dashboard` (REQ-SDB-001…008) |
| `task-resource-binding` | 5 | архив `task-resource-binding` (REQ-TRB-001…005) |
| `workspace-boundaries` | 2 | архив `model-gateway` (REQ-WSB-001…002) |

Всего 305 требований в 48 capability в `openspec/specs/` (число считается по заголовкам
`### Requirement`). Проверяется разбором собственным парсером платформы: стабильные
идентификаторы, хотя бы один сценарий у каждого требования, непустой Purpose у каждой capability.

### Реестр открытых решений ниже — исторический

Разделы до «Architecture v2» записаны до курса. Решения про зафризенные и заархивированные
change'и остаются как история; действует то, что сказано в разделе «Курс».

## Реестр открытых решений

### Программа автономных агентов (обсуждение с 2026-09-14)

Согласованы границы опционального управляемого пула с сохранением внешних
воркеров, автономного серверного исполнения и Dev-проверки по архитектурной
конфигурации через внешние инструменты. Нужна переносимость работы между запусками.
Карта программы и зависимостей: [`roadmap.md`](../tasks/multiaagent_env/roadmap.md).
Capability [`agent-work-continuity`](changes/agent-work-continuity/proposal.md)
принята и реализована: 10 требований, 12 задач, реальное continuity и Dev
принятие через внешний Jenkins. D1–D4 ратифицированы 2026-09-14, во всех
выбран B; конкретный harness остаётся отдельным решением.

Также подготовлены [`intent-traceability`](changes/intent-traceability/proposal.md)
(6 требований, 7 задач; I1-B, I2 и I3-B ратифицированы) и
[`review-work-items`](changes/review-work-items/proposal.md)
(7 новых требований code-review, 9/9 задач отмечены выполненными; R1-B, R2-B,
R3 и legacy R4-A ратифицированы; задачей ревью является только комментарий
типа task, требующий действия). `intent-traceability` остаётся
нереализованным черновиком; `review-work-items` реализован, но его дельта ещё
не синхронизирована и не заархивирована как принятая capability.

Подготовлены ещё три зависимых change:
[`agent-profiles-and-access`](changes/agent-profiles-and-access/proposal.md)
(8 требований, 6 задач; P1-B/P2-A/P3-B/P4-B ратифицированы),
[`managed-agent-execution`](changes/managed-agent-execution/proposal.md)
(9 требований, 9/9 задач отмечены выполненными; M1-B…M5-B ратифицированы;
controller/Job lifecycle доказан, но production coding harness ещё отсутствует) и
[`architecture-driven-dev-verification`](changes/architecture-driven-dev-verification/proposal.md)
принят и реализован: 8 требований и 8 задач; V1-B/V2-A/V3-B/V4-B ратифицированы.
Change ограничен Dev и внешним Jenkins; управляемый пул остаётся опциональным
отдельным сервисом.

### Ранее открытые решения

Решения, которые не может принять агент. Пока решение открыто, зависящие от
него задачи не стартуют.

| № | Решение | Блокирует | Состояние |
|---|---|---|---|
| **G1** | Целевые SLO по классам операций и бюджет ошибок | `intra` 1.1 | **ратифицировано 2026-09-09** — таблица ниже принята без изменений |
| **G2** | Пересмотр `ARCHITECTURE.md` §3.3: git-объекты хранятся более чем в одной независимой копии внутри региона | `intra` 1.4 | **ратифицировано 2026-09-09** — общая ФС остаётся допустимой для небольших развёртываний, но перестаёт быть единственной |
| **G3** | Арбитраж переноса дома репозитория: Р4а либо Р4б | `home-region` 1.4, 1.8 | **отложено до волны 4** — решается по реальным измеренным числам переключения при недоступном источнике |
| **G4** | Стенд для проверки | `trust` 1.10, демонстрации `home-region` | **принято 2026-09-09** — поэтапно, вариант ниже |

### G1 — принятые SLO (ратифицировано 2026-09-09)

Одно число «выше 99,99%» спроектировать нельзя: у классов операций разные
потолки и разные наборы зависимостей, а доступность последовательной цепочки
есть произведение доступностей её звеньев. Поэтому цель разбита по классам и
разнесена по этапам.

| Класс операций | После шагов 1–4 | Целевое | Бюджет при целевом |
|---|---|---|---|
| Чтение репозитория (`clone`, `fetch`, просмотр) | 99,9% | **99,99%** | 4,3 мин/мес |
| Запись в репозиторий (`push`) | 99,5% | **99,95%** | 21,9 мин/мес |
| API и операции над merge request | 99,9% | **99,99%** | 4,3 мин/мес |
| Деградируемые (поиск, семантика, агентские прогоны) | 99,0% | **99,5%** | 3,6 ч/мес |

Окно измерения — 30 дней скользящим окном.

**Почему запись ниже чтения, и это не занижение амбиции.** Чтение
обслуживается любой репликой, запись требует единственного писателя на
репозиторий — структурно более узкий путь. 99,99% на запись достижимы только
после ячеистой изоляции выкаток и прогрессивной доставки: основной вклад в
недоступность крупных систем дают изменения, а не отказы оборудования. Пока
этой работы нет, обещание 99,99% на запись будет числом на бумаге.

**Что означает принятие G1 практически:** `intra` 1.1 строит показатели именно
по этим четырём классам, и любая последующая задача принимается против них.

### G4 — принятый стенд (2026-09-09)

Проверено в текущем кластере, три факта:

1. **Нода одна** (`fedora`, `192.168.1.89`), а не две.
2. **`minikube` не видит собственный кластер** — `minikube profile list` падает
   с «no such container minikube», конфиг профиля говорит `driver: podman`, но
   контейнера нет, а нода названа по имени хоста. То есть «добавить вторую
   ноду» здесь не одна команда: кластер и инструмент рассинхронизированы.
3. **NetworkPolicy принимается API, но применять её некому** — в `kube-system`
   шесть подов, ни одного CNI-плагина с поддержкой политик. Тест на разрыв
   связи, построенный на NetworkPolicy, **пройдёт молча и не проверит ничего** —
   ровно тот «зелёный тест, который не может упасть», который запрещён
   `IMPLEMENTATION_PRINCIPLES.md`.

**Предложение по этапам:**

- **Шаги 1–3 — текущего кластера достаточно.** Там проверяется отказ *пода*, а
  не ноды: убитый ведущий Postgres, убитый узел хранения, старт при
  недоступной зависимости. Ограничение называется честно: доказан механизм, не
  доказано переживание отказа ноды.
- **Шаг 4 — нужен управляемый разрыв, а не остановленный процесс.** Остановка
  пода даёт «соединение отвергнуто», а проверять надо «пакеты исчезают»: в
  этом различии вся суть `trust` 1.10. Минимальное решение, работающее на
  текущем кластере, — прокси между «регионами», который умеет ронять трафик и
  добавлять задержку. Он же закрывает вторую дыру: без внесённого RTT
  географическая модель не проверяется вовсе.
- **Namespace'ы годятся** как адресное разделение регионов (свои Postgres,
  сервисы, DNS), но namespace — это метка, а не граница отказа и не граница
  сети. Для шагов 1–4 этого хватает; за границу отказа они не отвечают.
- **Три ноды, а не две**, когда дойдём до кворума на уровне нод: большинство
  требует нечётного числа независимых доменов, и на двух нодах кворум из трёх
  членов теряет большинство при падении той ноды, где их два. Две — неверное
  число.
- **Второй хост** — только для шагов 5–6 и для честных цифр доступности:
  общий хост означает общее питание, ядро и диск, то есть не второй домен
  отказа.

### Пересмотренный MVP-критический путь (2026-09-21)

Отдельный change
[`mvp-ai-programming-path`](changes/mvp-ai-programming-path/proposal.md)
связывает сценарий `tasks/multiaagent_env/ai-programming.md` с техническими
change'ами и вводит интеграционную capability `ai-programming-lifecycle`
(`REQ-AIP-001…011`).

Проверка текущей системы выявила принципиальный разрыв: workbench пока
сохраняет намерение как обычную задачу, а managed worker только сообщает
`completed` и не запускает coding harness. Поэтому transport-цепочка
`task → Job → MR` больше не считается достаточной.

Критический путь: durable human/agent chat → explore → versioned intent/proposal
→ human-approved specification → task DAG → internal agent pool /
OpenAI-compatible model → real managed coding harness → repository checks → Dev
deploy/verify → review/rework → human acceptance → sync/archive. IFT/НТ,
multi-region, автослияние и несколько реализаций production harness остаются
вне MVP; подключение собственных моделей через единый OpenAI-compatible
transport входит в MVP.

После MVP предложен change
[`spec-driven-acceptance-execution`](changes/spec-driven-acceptance-execution/proposal.md):
сценарии остаются частью `spec.md`, а объявленные обязательные проверки должны
исполняться на точном SHA и определять объективную готовность к человеческой
приёмке. Текущие AAP/MVP-прогоны не зависят от будущего runner.

### Продолжаемая coding-сессия при лимите модели (2026-10-02)

[`model-limit-continuation`](changes/archive/2026-10-06-model-limit-continuation/proposal.md) — REQ-ACI-025…030 в
capability `agent-coding-iteration`: ожидание лимита модели не тратит попытки и ограничено
суммарным временем из профиля, время сброса читается из ответа, продолжение начинается с границы
стадии, пауза общая для deployment, человек видит ожидание и может отменить или продолжить сейчас.
Решения MLC1–MLC5 приняты пользователем. Change реализован и заархивирован 2026-10-06 (дельта слита
в `specs/agent-coding-iteration`; живой прогон 6.1 на стенде нашёл и закрыл два дефекта: хеш checkpoint
и пауза для новых intent'ов). На него опираются задачи 3.1, 3.4, 3.5 `model-deployment-token-budget`.

### Отложенный старт задач и очередь запусков (2026-10-06)

Change [`scheduled-task-start`](changes/archive/2026-10-06-scheduled-task-start/proposal.md) реализован и заархивирован 2026-10-06
(capability `scheduled-task-start`, REQ-STS-001…006): время старта у задачи (`start_not_before`), очередь запусков без потерь для
всех ролей, старт в срок и после простоя, видимость ожидания. Объём выбран пользователем; не входят ночное окно репозитория и cron.
Развилки F1–F3 и решения STS-D10 (опрос открытых задач без intent'а) и STS-D11 (ждущий intent не закрывается, когда профиль пропал
на время) приняты пользователем. Документация: [4.12](../docs/ru/manual/04-repositories.md), [11.3](../docs/ru/manual/11-mcp-and-agents.md).

Живой прогон 4.1 на стенде (протокол в `changes/archive/2026-10-06-scheduled-task-start/evidence/`) нашёл и закрыл пять дефектов:
отложенные задачи в опросе, гонка `reserve`, закрытие ждущего intent'а при пропаже профиля, слот повторных попыток и окно после
конца run'а (STS-D12, STS-D13). Открыто и не блокирует: run в `waiting_human` слота не держит, хотя его Job ещё работает.

### Продуктовый AI-процесс — постановка 04.10.2026

Новый change [ai-product-lifecycle-workbench](changes/ai-product-lifecycle-workbench/proposal.md)
развивает интеграцию `ai-programming-lifecycle` и раскрывает `agent-coding-iteration`
в общем процессе Discovery/Delivery. V1: контракт определения, просмотрщик и
запуск/пауза/продолжение/отмена; согласования на существующих страницах.
V2: визуальный редактор того же контракта. Каждый execution сохраняет свою версию.
Это постановка для ревью, не заявление о готовности; открытые задачи ACI/MVP
и их доказательства остаются самостоятельными. Порядок — [tasks.md](changes/ai-product-lifecycle-workbench/tasks.md),
решения и границы — [design.md](changes/ai-product-lifecycle-workbench/design.md).

### Audit & Improvements — аудит 26.09.2026

Предложение [audit-improvements](changes/audit-improvements/proposal.md)
на baseline `e0b7251bc06fd113cd684dad7441c7826c0ba8d5`: 12 находок и
REQ-AUD-001…012. Приоритет — границы REST/MCP и Dev lease, проверяемый SHA
слияния, атомарность task/outbox, жизненный цикл и snapshot общего Dev.
Далее — достоверность architecture.yaml, lifecycle спецификаций, restore и CI.
Статические доказательства и ограничения охвата находятся в
[реестре аудита](changes/audit-improvements/audit.md), порядок работы — в
[tasks.md](changes/audit-improvements/tasks.md). Аудит не означает приёмку
исправлений и не заменяет существующие MVP-задачи; решения D1–D3 требуют ревью.

### Возврат отменённой задачи и порядок в каталоге моделей (2026-10-06)

После `scheduled-task-start` по списку остаточных пунктов пользователь выбрал три: возврат отменённой задачи, фильтр опроса по
репозиториям (отдельным MR, без change'а) и порядок в каталоге моделей. Два change'а:
[`reopen-cancelled-task`](changes/archive/2026-10-06-reopen-cancelled-task/proposal.md) (REQ-RCT-001…003) и
[`model-catalog-cleanup`](changes/archive/2026-10-06-model-catalog-cleanup/proposal.md) (REQ-MCC-001…004). Решения пользователя: выбор в списках —
«скрывать совсем», удаление — «мягкое с проверкой ссылок». Платформенные части и страницы обоих слиты (RCT 1.1, 2.1; MCC 1.1, 2.1,
2.2); документация: [4.12](../docs/ru/manual/04-repositories.md) (возврат отменённой задачи) и 13.1.2 (каталог моделей). Оба заархивированы 2026-10-06 (capabilities `cancelled-task-reopen`, `model-catalog-lifecycle`).

### Брошенный run в `created` (2026-10-07)

Остаточный пункт после трёх change'ов 2026-10-06: run в `created`, который никто не запустил, считался «идущим» вечно и мешал
менять время старта, возвращать отменённую задачу и удалять сущности каталога. Change [`stale-created-runs`](changes/archive/2026-10-07-stale-created-runs/proposal.md)
(REQ-SCR-001…002): такой run старше 24 часов в этих проверках не считается идущим, сам не закрывается; платформенная часть и документация слиты и заархивированы 2026-10-07 (capability `agent-run-liveness`);
документация в [4.12](../docs/ru/manual/04-repositories.md) и 13.1.2. Там же записано, что run в `waiting_human` слота профиля не держит по
замыслу (Job удаляется recovery-проходом; STS-D13 этим закрыт).

### Репозиторные задачи сборки: `.platform/tasks.yaml` (2026-10-07)

Change [`repository-native-build-tasks`](changes/archive/2026-10-07-repository-native-build-tasks/proposal.md)
(capability `repository-build-tasks`, REQ-RBT-001…006) реализован и заархивирован 2026-10-07, 6/6 задач.
Находка перед реализацией 1.1: `.platform/tasks.yaml` уже существовал в проде
(`crates/spec::task_graph`, ACI28/`declared_task_checks_at`) — расширен, а не продублирован. 1.2 переиспользовала
существующий `CheckRunRepository` вместо новой таблицы. 2.1 нашла, что внутренний executor по сути уже был
частью `validate_proposed_change`/NF-24 — не хватало только per-task persistence. 2.2 добавила закрытый набор
`runner` (`local`/`jenkins`), новый маленький Jenkins-адаптер (не переиспользует `JenkinsAgentExecutionAdapter`
из `ai-product-lifecycle-workbench` 4.7 — разный контракт, тот же приём D15 для секрета). 3.1 убрала один
изъян: `legacy-verify` (`.platform/verify.yaml`) получает тот же нормализованный результат, что и объявленная
задача. 3.2 — живой dogfood на стенде (реальный Rust-проект, реальный k8s Job, настоящее падение теста,
Jenkins-путь явно отказал без конфигурации — честно, не молча). Документация — раздел
[11.6.1–11.6.2](../docs/ru/manual/11-mcp-and-agents.md) и 13 (`APP_BUILD_TASK_JENKINS_BASE_URL`/`_JOB`).

Открыто, не закрыто этим change'ом: объявленные `artifacts` задачи нигде не резолвятся в ссылку или причину
отсутствия (тот же пробел уже называл более ранний dogfood `mvp-ai-programming-path` 4.2); `image`/`network`/`cache`
per-task не потребляются исполнителем — один общий `image` вызова `validate_proposed_change` управляет всем
resolved-набором; нет Basic/token-аутентификации к самому Jenkins; смешанный `runner`-граф в одном вызове не
поддержан — решение пользователя, когда это понадобится.

### Образы агентов и детальный журнал managed-запуска (2026-10-08)

Change `agent-images-and-run-journal` заархивирован 2026-10-08 ([`archive/2026-10-08-agent-images-and-run-journal`](changes/archive/2026-10-08-agent-images-and-run-journal/proposal.md)); доказательство живого прогона — `evidence/3.1-live-run-2026-10-08.md` там же.
Принятые capability `agent-runtime-images` (REQ-ARI-001…007), `agent-run-journal` (REQ-ARJ-001…006, 009) и `agent-task-history` (REQ-ATH-001…002).
Пользователь 2026-10-08 выбрал: образ собирает и пушит в registry сам пользователь, платформа только
регистрирует ссылку с digest и проверяет её (I1); журнал пишет полные тексты раундов с маскированием
секретов (J1); свой registry в `demo/`, адрес не зашит, registry — сущности каталога организации, их много, с настраиваемым поиском образов (D3, D3a, D3b); обязателен стековый
тег задачи — по словарю стековых тегов организации (D5); история ведётся не только в run, но и в задаче: история задачи (события управления, пишутся всегда) и раскрываемый из неё детальный журнал run, который включается и выключается (D14–D16, вариант B). См. [design.md](changes/archive/2026-10-08-agent-images-and-run-journal/design.md). Решение D17 (профиль без образа не работает) и список открытых вопросов — в конце design.md. Вынесено за пределы change'а: организационная область slug registry и образа. Bearer-аутентификация registry сделана отдельным change'ом `registry-bearer-auth` (REQ-ARI-009, заархивирован 2026-10-09, [`archive/2026-10-09-registry-bearer-auth`](changes/archive/2026-10-09-registry-bearer-auth/proposal.md)): адрес службы токенов и тип входа пишутся в настройках registry, проверено на настоящем `distribution` с токенами и живьём на анонимных токенах Docker Hub и GHCR; Harbor на живом экземпляре не проверялся. Кэш токенов в памяти, вариант `oauth2` и тексты отказов сделаны change'ом `registry-auth-followups` (см. ниже). Pull secret для Job'а из учётных данных registry сделан отдельным change'ом `registry-pull-secret` (REQ-ARI-008, заархивирован 2026-10-09, [`archive/2026-10-09-registry-pull-secret`](changes/archive/2026-10-09-registry-pull-secret/proposal.md)): Job тянет образ из registry с паролем, проверено на стенде; recovery-Job закрыт change'ом `registry-auth-followups`; не покрыты образ валидации и советник.

Change `registry-auth-followups` заархивирован 2026-10-09 ([`archive/2026-10-09-registry-auth-followups`](changes/archive/2026-10-09-registry-auth-followups/proposal.md)); его дельта уточняет REQ-ARI-008 и REQ-ARI-009, новых требований нет (capability `agent-runtime-images` остаётся с 9 требованиями). Покрыто: тексты отказов службы токенов (`anonymous` не говорит об учётных данных registry, коды ответов и «needs credentials»); `login_type: oauth2` (`POST` формы, пароль в теле, поле токена `access_token`); кэш токенов в памяти (срок службы токенов не более 300 с минус 10 с, 256 записей, ключ с SHA-256 пароля и областью, один новый токен вместо отвергнутого); возобновлённый run наследует закреплённый профиль прерванного, Job возобновления идёт на его образе с pull Secret. Доказательство — тесты на настоящем `distribution` со службой токенов, тест сервера на настоящей базе и тесты контроллера против фейкового API Kubernetes с мутациями; руководство, раздел 13.1.3, обновлено. Не покрыто: образ валидации и образ советника не получают учётные данные registry; `oauth2` и Harbor на живых службах, а также recovery на стенде (`demo/stand-locked-registry.sh`) не проверялись.


## Durable validation runtime — предложение 2026-10-09

[`durable-validation-runtime`](changes/durable-validation-runtime/proposal.md) устраняет два доказанных препятствия: длительный validation Job теряет MCP-ответ, а server integration test не имеет disposable Postgres внутри Pod. Предлагаются долговечный execution ID, MCP/REST/UI status/logs, isolated service profiles/preflight, deadline/cancel/reconciliation. Это предложение, не принятая capability; реализация начинается после слияния proposal и adoption. Runtime slice нужен для настоящего red/green ai-product-lifecycle-workbench 4.47. Увеличение квоты и shared build cache в этот change не входят.

## Architecture v2 — направление принято 2026-10-15

[`architecture-v2`](changes/architecture-v2/proposal.md) — ревизия архитектуры:
платформа переходит от Git-centric agent platform к Enterprise Agentic
Engineering Platform. Главный вывод анализа: центр системы — не Git hosting, а
`repo_id` как обязательная область действия run'а, задачи, context pack и
продуктового процесса. Его заменяет пара EngineeringChange + WorkPackage.
Принятые SPI (`AgentHarnessAdapter`, `ModelAdapter`) не используются; worker
держит ключ провайдера, поэтому квоты и запрет egress кооперативны.

Все двенадцать решений `AV2-D1…D12` приняты пользователем 2026-10-15
([design.md, раздел 27](changes/architecture-v2/design.md)):

| № | Решение |
|---|---|
| D1 | Гипотеза подтверждена с поправкой: центр — EngineeringChange, Git — source of truth и ресурс |
| D2 | EngineeringChange — эволюция `spec_change`, одно понятие change'а |
| D3 | Только собственный Git hosting; `GitProviderAdapter` удаляется |
| D4 | Model Gateway обязателен для всех managed-вызовов моделей |
| D5 | Postgres/pgvector + tantivy до измеренного предела |
| D6 | xDLC — эволюция product_process |
| D7 | Ф0 параллельно MVP; Ф1–Ф2 после приёмки `ai-product-lifecycle-workbench` 5.1 |
| D8 | Свой agent loop за `AgentRuntime`; Rig — spike с тремя условиями (раздел 9.2a) |
| D9 | Engineering Knowledge Graph в Postgres |
| D10 | Evidence в формате in-toto сейчас, подпись в Ф6+ |
| D11 | mistral.rs с приёмочным прогоном, fallback vLLM; прогон отложен — GPU-узла нет |
| D12 | Workstation как execution target — DESIGN NOW / IMPLEMENT LATER |

**Порядок фаз** ([design.md, раздел 24](changes/architecture-v2/design.md)):
Ф0 границы, SPI и Model Gateway → Ф1 EngineeringChange + WorkGraph → Ф2
Evidence + xDLC; параллельно Ф3 AgentRuntime, Registry и Evals; далее Ф4
multi-repo, Ф5 Context Fabric, Ф6 Execution Fabric, Ф7 Knowledge Supply Chain,
Ф8 multi-agent по WorkGraph, Ф9 closed-loop delivery. Каждая фаза — отдельный
change со своими REQ-ID.

**Найдено spike'ом 2.1** ([evidence](changes/architecture-v2/evidence/2.1-output-cap.md)):
решение 3 `model-deployment-token-budget` (`output_cap_parameter`) не
реализовано, и задачи на него нет. Worker шлёт лимит ответа только как
`max_tokens`, каталог отвергает поле. **Решено пользователем 2026-10-15
(вариант B):** решение 3 реализуется в Model Gateway в Ф0, отдельной задачи в
`model-deployment-token-budget` не будет. До Ф0 квота не совместима с моделями,
которые принимают только `max_completion_tokens`; это принятое ограничение.

**Найдено spike'ом 2.4** ([design.md, раздел 7.5](changes/architecture-v2/design.md)):
четыре сущности задач — уровни одной модели, не дубли; три дублирования
состояния. **Дефект, подтверждённый прогоном:** adopt копирует все задачи
change'а в каждый репозиторий его scope (3 строки × 2 репозитория → 6 задач);
для однорепозиторных change'ов не проявляется. **Решение пользователя
2026-10-15:** исправление — в Ф1; до Ф1 change'ы делаются по одному на
репозиторий.

Change [`task-resource-binding`](changes/archive/2026-10-20-task-resource-binding/proposal.md)
исправляет fan-out задач при принятии multi-repo change'а. В каждой строке
`tasks.md` такого change'а указывается `репозиторий: <path>` в группе
метаданных; `<path>` — текущий `repository.path` одного из репозиториев его
`scope.yaml`. Для одного репозитория привязка может отсутствовать, для
нескольких она обязательна. Валидатор отвергает путь вне scope, неоднозначный
путь и строку без привязки в multi-repo change'е; принятые решения перечислены в
[`design.md`](changes/archive/2026-10-20-task-resource-binding/design.md). Пример допустимой строки:

```md
- [ ] 1.2 Реализовать API для заказов (Sonnet; зависит от 1.1; репозиторий: enterprise-git-platform; REQ-TRB-001; доказательство: тест на настоящем API; ловушка: тест проверяет копию).
```

Change [`engineering-change`](changes/archive/2026-10-20-engineering-change/proposal.md) (Ф1b) делает граф change'а одним объектом:
один компактный ответ со всеми пакетами и рёбрами (инструмент `get_work_graph`),
проверка графа до создания задач и версия графа; пакет — это `agent_task`, нового `work_package_id` нет.
Решения D1–D7 — в [`design.md`](changes/archive/2026-10-20-engineering-change/design.md).
Change `multi-repo-orchestration` (Ф4) собирает MR change'а на нескольких репозиториях в набор
без координированного workspace: набор выводится из следа, который оставили задачи (`agent_provenance`,
действие `open_merge_request`, и привязка задачи к MR). Готовность считает одна функция для обоих видов
наборов; читать набор можно REST-запросом `GET /systems/{id}/spec/changes/{slug}/set` и
инструментом `get_change_set`. Слить набор можно только человеку: `POST …/set/merge` идёт в порядке
зависимостей между репозиториями, отказывает до слияния при неготовом наборе, останавливается на
первой ошибке и продолжает с неслитого. Атомарности нет. Руководство —
[раздел 11.8.5 руководства](../docs/ru/manual/11-mcp-and-agents.md).

**Найдено spike'ом 2.2** ([evidence](changes/architecture-v2/evidence/2.2-gateway-latency.md)):
hop gateway со стримингом добавляет к TTFT меньше 1 мс по медиане и до 10 мс
по p95 на Ollama стенда; задержка не мешает Ф0.

**Найдено spike'ом 2.3** ([evidence](changes/architecture-v2/evidence/2.3-keycloak-token-exchange.md)):
token exchange Keycloak 26.0 не выражает токен агента — audience
расширяется, а не сужается, `exp` наследуется, поля change/package/capabilities
игнорируются. Токен агента выпускает Identity Broker платформы; Keycloak
остаётся источником личности человека.

**Найдено spike'ом 2.5** ([evidence](changes/architecture-v2/evidence/2.5-rig-runtime.md)):
на `rig-agent` 0.44.0 все три условия раздела 9.2a выполнены с оговорками —
Rig годится как вторая реализация `AgentRuntime` в Ф3, основной loop остаётся
платформенным до сравнения на eval-наборе. Агрегат usage в Rig молча занижает
(использовать usage по вызовам), паузу от отмены различает флаг платформы,
в checkpoint — только сообщения платформы.

**ADR оформлены** ([adr/](changes/architecture-v2/adr/)): ADR-V2-003 (Model Gateway),
ADR-V2-004 (SPI только с первой реализацией), ADR-V2-005 (bounded contexts),
ADR-V2-006 (deployable'ы), ADR-V2-017 (без встроенного pipeline engine). При проверке
фактов найдено: у `ObservabilityAdapter` нет реализации в production (только тестовый
double); `knowledge-workers` как отдельный процесс опирается на неизмеренную
гипотезу и вынесен в условный.

**`ARCHITECTURE.md` приведён в соответствие** (3.2): убраны встроенный pipeline engine и
фаза 6, `InferenceProvider` и дефолтные модели; добавлены принцип 9 (трейт с первой
реализацией), Model Gateway и направление v2 в §4.15.

**Состав Ф0 согласован 2026-10-15** ([design.md, раздел 24.1](changes/architecture-v2/design.md)): пять срезов — уборка, gateway-проброс (shadow), gateway принуждает, cutover и отзыв ключа, доказательства и эксплуатация. Решения: токен сессии — существующий run grant; после cutover ключи только в хранилище `platform`; в Ф0 из `metadata` выносится только ядро Model. **Исправлено:** token-budget 2.4 не «заменена», а уже выполнена (commit `7d91af0c7`, 2026-10-07); gateway уберёт её промежуточный механизм в срезе S4. Решено: 5.1 и 5.2 доказываются сейчас на текущем механизме, затем повторяются на gateway (срез S5).

**Change Ф0 выполнен и заархивирован 2026-10-22** ([`model-gateway`](changes/archive/2026-10-22-model-gateway/proposal.md)): REQ-MGW-001…010, REQ-WSB-001…002, 24 задачи, все закрыты; заметки «Сделано» с коммитами лежат в архивном `tasks.md`. Пять развилок GW-D1…GW-D5 решены пользователем 2026-10-15 по рекомендациям: режим — настройка deployment; deployment в пути URL; умолчание `output_cap_parameter` — `max_tokens`; сквозной метод в `ModelAdapter`; проверки модели через gateway со служебной аутентификацией.

**Остаток после Ф0:** spike 2.6 (mistral.rs) отложен до появления GPU-узла. Шаги от 2026-10-15 (срез S1, 5.1 и 5.2 `model-deployment-token-budget` на текущем механизме) этот абзац больше не ведёт: срезы Ф0 закрыты архивом `model-gateway`.

## Context Fabric — первый срез Ф5 (2026-10-24, заархивирован 2026-10-26)

[`context-fabric`](changes/archive/2026-10-26-context-fabric/proposal.md) переносит выбор контекста задачи с worker'а на платформу. По запросу (`compile_context_pack` в MCP и `GET /repos/{id}/agent-tasks/{task_id}/compiled-context`) платформа возвращает манифест версии 3 и текст каждого элемента: связи задачи первыми, попадания поиска по семи индексам в остаток бюджета. Worker показывает модели ровно элементы манифеста. Справочник с форматом и примером реального вызова: [docs/ru/context-compilation.md](../docs/ru/context-compilation.md).

Change выполнен и заархивирован 2026-10-26: capability [`context-fabric`](specs/context-fabric/spec.md) (REQ-CFB-001…005). Сделаны все 22 задачи: контракт `KnowledgeStore`, отбор, бюджет и манифест версии 3, компиляция по запросу и чтение в worker'е, набор проверок на утечку, предел на файл и порядок списка невместившегося (CF-D8…CF-D12), компиляция для задачи без adopted change'а (CF-D13), четыре офлайн-замера и живой прогон.

**Что измерено** (отчёты в `evidence/` архива): офлайн, без вызовов модели, на 12 закрытых задачах (89 изменённых файлов кода слитых MR), бюджет 6000 токенов. Результат — прокси полноты контекста, не успеха run'а. В пакете файлов MR: 5 (4.1), 13 (4.3, после предела на файл), 3 (4.4, после 3.5 и 3.6, регресс), 12 (4.5, после 3.7 и 3.8); рендер worker'а — 11. Живой прогон 4.6 на трёх ad-hoc run'ах одной модели: в двух, идущих в зачёт, `scope_files` больше нуля; третий показал дефект пути в обратных кавычках, он исправлен.

**Не доказано:** что пакет повышает успех run'а или снижает стоимость. A/B на eval-наборе, критерий выхода Ф5 в `architecture-v2` (раздел 24), не проводился. Пробел без задачи: если у change'а нет одобренного коммита proposal или снимка, его файлы в пакете отсутствуют, а `unavailable` об этом молчит.

## Экономия токенов харнесса (2026-10-20, заархивирован 2026-10-27)

[`harness-token-economy`](changes/archive/2026-10-27-harness-token-economy/proposal.md) снижает плату managed-агента за пересылку истории и за исследование без результата. Change выполнен и заархивирован 2026-10-27: capability [`harness-token-economy`](specs/harness-token-economy/spec.md) (REQ-HTE-001…005). Все задачи 0.1–4.5 сделаны и закрыты на платформе.

**Что изменилось по замерам.** Endpoint `deepseek-v4-flash` кэширует префикс запроса, а его ключ кэша включает `tools` и `tool_choice` (`evidence/cache-3-2.md`). Поэтому решения поправлены. Маскирование старых результатов есть, но по умолчанию выключено: на двух run'ах с кэшем оно обошлось в 2,3 раза дороже по `credit` входа. Список инструментов и `tool_choice` не меняются между раундами: последний раунд explore (2.4), срок записи propose (2.5), стадия плана coding (4.4). Вывод команды усекается из середины, лимит задаётся полем deployment (4.5). Размер страницы чтения стал полем deployment, по умолчанию остался 3 КБ (3.3).

**Что измерено** (отчёты в `evidence/` архива). Explore: вход 92 474 → 78 561 и 69 768 токенов на той же задаче (3.1). Стадия плана coding с инструментами: раунд плана из кэша на 96–98% вместо 3%, `credit` run'а −27…−32% (повтор запросов трёх run'ов, 4.4). Большая страница чтения (12 КБ) подняла вход и `credit` explore на четверть (3.3).

**Не доказано.** Доля `plan_invalid` на живых coding-run'ах после 4.4: ни один run на новом образе ещё не дошёл до плана. Проба общего префикса между run'ами (вопрос 3 записки 4.3) не заведена задачей. Граница размера запроса, цена и приёмка по стоимости ведутся в `managed-agent-operability` (6.4, 6.8, 6.9).
