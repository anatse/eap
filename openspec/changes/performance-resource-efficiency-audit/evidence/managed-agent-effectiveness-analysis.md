# Managed Agent Effectiveness — анализ исторических run'ов (P0.3a)

Источник: `list_agent_runs(repo_id="b55623ed-10b1-414b-8985-3f8da06df039", limit=200)` через MCP,
собран 2026-12-05. Базовый EAP commit: `7610c7238`.

## 1. Раздельная статистика External vs Managed

| Категория | Кол-во | Доля |
|---|---|---|
| Managed (harness=managed) | 1 | 0.5% |
| External (opencode + codex) | 199 | 99.5% |
| Unknown harness | 0 | 0% |

По типу токена: agent 153, human 47.

## 2. Состояние выборки (n=200)

| Статус | Кол-во | Примечание |
|---|---|---|
| completed | 27 | терминальные, реальные попытки |
| failed | 13 | терминальные, отказ |
| cancelled | 144 | терминальные, отменены |
| created | 12 | не Started, ожидают |
| running | 4 | в процессе |

**Отменённые (144): 143 из 144 — "never started" (abandoned_created).** Созданы, но nunca попали к воркеру; съёваны жизненным циклом после порока abandon (~24–38 ч, медиана ~25 ч). **Это не неудачи агентов** — это записи, которые так и не начали исполнение. 0 started-then-cancelled.

## 3. Managed runs — эффективность не определима

Всего managed runs = **1**:
- `ab9e762d-…`: completed, 10 с, модель `deepseek-v4.1-flash-1017`, профиль `openai-compatible-explore-worker`,
  tokens in/out = 5352/326, cost = null, outcome `explore_answered` ("explore answered from 18 source(s) after 2 tool call(s)").

Вывод: единственный managed run **завершился успешно**. Доля успешных managed runs среди ожидающих успеха = 100% (n=1), но выборка недостаточна для обобщений. На утверждение владельца "большинство managed прогонов заканчивается неуспешно" данных в выборке нет (смешена с external).

**Критический gap:** `get_agent_run` и `get_agent_run_journal` для managed run `ab9e762d` теперь возвращают "agent run not found" — запись, вероятно, удалена ретенцией или недоступна по scope. Журнал managed run'а недоступен дляフォрензики. Это регистрируется как gap G7 (см. ниже).

## 4. External runs — классификация

### Completed (27) — 대부분 REAL_ENGINEERING
Человеческие токены (codex), открыты MR, реализованы задачи, пройдены make check / интеграционные тесты. Примеры: "Реализация task 4.4 подготовлена в MR", "Все пять конфликтов MR разрешены", "Task 3.1 опубликована в draft MR". Это реальные принятые инженерные изменения, не тесты.

### Failed (13) — классификация причин (уровень доказательности)
| run (кратко) | statuss | причина завершения (суммари) | классификация | доказательность |
|---|---|---|---|---|
| c1d5219d | failed | AI review публикует только summary comment; нет Check Run / связи с Merge Gate | HARNESS_LOOP / COMPLETION_PROTOCOL | PROBABLE |
| c4cd4d76, 1e15b397, c50d0173 | failed | Read-only live-acceptance: отсутствует AI review репозиторий/орг-конфиг | TOOL_UNAVAILABLE / ENVIRONMENT_FAILURE | CONFIRMED (суммари) |
| bb6ebf86, e2d1c7c9, e23b5612, fb7fa1b5, 8491adfe | failed | Неуспешный read-only API probe, состояние не менялось | TOOL_UNAVAILABLE | CONFIRMED |
| c35e9ff1 | failed | AI review отключён, нет теггированного процесса, нет ревьюеров | ENVIRONMENT_FAILURE / AUTHORIZATION | CONFIRMED |
| 17001430 | failed | Схема не определена в design, код не менялся | TASK_DEFINITION / PLATFORM_DEFECT | HYPOTHESIS |
| cd9c7090, 42b02b56 | failed | Исправленное proposal всё ещё не проходит проверку платформы | TASK_DECOMPOSITION / BUILD_TEST_FAILURE | PROBABLE |

**Вывод:** отказы external runs — в основном отсутствие конфигурации (AI review, ревьюеры, тегированный процесс) и невыполнение критериев платформы, а не неэффективность агента. Отрицание "неудача агента" для этих случаев не подтверждается.

### Cancelled (144) — lifecycle, не неудача
Все — agent-токен (opencode) runs, созданные и nunca Started, съёwane sweeps. Причина: abandon threshold. Классификация: LIFECYCLE / OWNER_CANCELLED (автоматический sweep), UNKNOWN для одной записи.

## 4a. Покрытие telemetry (уточнение причин отсутствия данных)

По коду (`apps/agent-controller/src/worker.rs`):
- `record_agent_run_usage` вызывается в `record_model_response` после каждого model turn (вкл. `input_tokens`/`output_tokens`/`provider_usage`).
- В терминальный переход (`report_terminal_with` → `add_terminal_usage`) токены пишутся **только если** `known_usage_count > 0`, т.е. хотя бы один model response с usage был зафиксирован.
- Если модель не вернула usage или harness не вызвал `record_agent_run_usage` — terminal tokens/cost не пишутся.
- `usage_source` пишется как `"model-endpoint"` только при наличии usage.

По данным: tokens у 1/200 runs (единственный managed), cost у 0/200. Журналы исторических runs пустые (`journal_enabled=true`, `entries=[]`).

Возможные причины отсутствия usage/cost у external runs (не дефект EAP автоматически):
1. Harness не передал usage (self-отчёт, REQ-AOBS-003) — внешние харнессы не передают стоимость и журнал (подтверждено владельцем).
2. Run не достиг терминального перехода с usage (created/cancelled — never started).
3. Запись удалена ретенцией (у managed run `ab9e762d` get_agent_run теперь 404).
4. Журнал не писался harness'ом (round'ы не записывались) или удалён ретенцией.

**Причина не подтверждена как дефект реализации.** Отсутствие usage у внешних харнессов — ожидаемо по владельцу. Отсутствие у managed run'а — gap (одна запись, ретенция).

## 5. Качество Context Fabric (управляемый run)

Единственный managed run: explore, 18 источников, 2 tool call'а, 10 с. Контекст pack не доступен дляフォрензики (get_agent_run 404). Вывод о достаточности контекста — невозможен (INCONCLUSIVE). Регистрируется как gap.

## 6. Поведение harness и модели (по external runs)

External completed runs показывают erfolgные инженерные стадии (реализация, валидация, MR, make check). Повторяющихся неудачных действий в выборке не зафиксировано (отказы — конфигурационные). Harness vs модель обоснованно не разделяется — отсутствуют журналы раундов.

## 7. Объяснимость отказов для владельца

По текущему UI/API можно установить: статус run'а, summary, outcome, created/started/finished. **Нельзя** установить: на какой инженерной стадии возникла проблема, какие tool call'ы делались, какая модель/версия, какой контекст получал агент, почему остановился (дляmanaged — запись недоступна). Диагностические отчёты по реальным managed runs не moguть быть собраны (n=1, журнал недоступен).

## 8. Границы репрезентативности

- Выборка — исторические dogfood runs текущего репозитория, не reprezentativна для production managed execution.
- Managed выигрыш не измерялся (n=1 explore, не coding).
- Нельзя выводить эффективность production-агентов без стратификации.
- Отменённые runs (144) не являются неудачами агентов.

## 9. Gap-регистр (дополнение к §6 design.md)

| Gap | Метрика | Причина | Влияние | Решение |
|---|---|---|---|---|
| G7 | Журнал и детали managed run'а (forensics) | get_agent_run/journal 404 после сбора; ретенция или scope | Невозможноフォрензически проанализировать единственный managed run | FIX — запросить у владельца доступ/ретенцию; иначе принять как Unknown |
| G8 | Usage/cost внешних харнессов | Внешние харнессы не передают (по владельцу) | Стоимость external = неизвестна, не ноль | ACCEPT — не считать нулевой стоимостью |
| G9 | Доля успешных managed runs | n=1 | Недостаточно для вывода | HOLD до managed diagnostic pilot |

## 10. Выводы для владельца

1. **Real share of successful managed runs among those expecting success:** не определимо (n=1, успех; выборка не代表тивна).
2. **Основная масса отменённых run'ов (144/144 never started) — не неудачи агентов**, а lifecycle sweep nunca Started записей.
3. **Отказы external (13) — конфигурационные** (AI review, ревьюеры, проверки платформы), а не неэффективность агента.
4. **Telemetry токенов/стоимости отсутствует у 199/200 runs** — ожидаемо для внешних харнессов; gap у managed run'а (ретенция).
5. **Оптимизации O1–O7 на основании времени одной неуспешной попытки не рекомендуются.** Сначала: управляемая эффективность (доля успешных задач), качество контекста, объяснимость отказов.
6. **Гипотеза владельца "большинство managed runs неуспешны" не подтверждена данными** (eine запись, успех) и не опровергнута (n=1).

## 11. Минимальный план диагностических прогонов (отдельный Owner GO)

- Подключить model deployment (каталог пуст).
- Один калибровочный managed run на изолированном fixture (D1–D3).
- Зафиксировать usage, журнал, checkpoint, outcome.
- Сравнить с эквивалентным external run.
Не запускать без отдельного GO.
