# Product findings — public agent showcase

Отдельная запись блокера: [`blocker-managed-approval-resume.md`](blocker-managed-approval-resume.md).

Наблюдения из Gate B0. Новые продуктовые change'и не открываются, roadmap не меняется.
Сопоставление с `openspec/project.md` и существующими change'ами — ниже.

## F-01 — Managed continuation dispatch

- **Факт:** `resume_checkpoint` создал continuation run `de75a4c3…` (parent `1cb52858…`), но Kubernetes Job не создан в пределах наблюдения.
- **Контракт:** managed execution (`managed-agent-operability`), checkpoint/continuation (`agent-coding-iteration` archive, `registry-auth-followups`).
- **Влияние на Proof-Driven Delivery:** результат остаётся без исполнения и terminal evidence; прослеживаемость run есть, результата нет.
- **Подтверждённость:** высокая для наблюдаемого отсутствия Job; причина не установлена.
- **Приоритет:** высокий (блокирует managed-сценарий).
- **Вопросы:** должен ли `resume_checkpoint` сам создавать Job для managed run или только для внешнего continuation? Кто владеет dispatch после checkpoint?

## F-02 — Approval and continuation semantics

- **Факт:** approval `2a3d743b…` привязан к run `1cb52858…`, evaluation `c0ff9869…` и `facts_hash`; continuation run `de75a4c3…` не имеет своей evaluation/approval.
- **Контракт:** `agent-execution-policy` (REQ по `human_gate`/`escalate`), `repo-scoped-agent-path-policy` (approval по run/action/hash), `agent-native-sdd` (human gate).
- **Влияние:** после resume разрешённая операция может снова требовать approval для идентичного изменения только из-за нового run ID.
- **Подтверждённость:** высокая для привязки approval; необходимость повторного approval для continuation — архитектурная гипотеза, не подтверждена экспериментом.
- **Приоритет:** высокий.
- **Вопросы:** переносится ли approval на continuation run по нормативному контракту? Если нет — как избежать повторного одобрения одной операции?

## F-03 — Recovery event processing

- **Факт:** `request-recovery` создал outbox `6657646a…` (topic `agent-checkpoint-recovery`, `sent_at` установлен), но controller не создал Job и не записал recovery-событий в лог за 2+ минуты.
- **Контракт:** checkpoint recovery consumer controller'а; `agent-coding-iteration`/managed execution.
- **Влияние:** recovery считается принятым платформой, но фактически не продолжает исполнение; это скрывает блокер от оператора.
- **Подтверждённость:** высокая для факта отправки; обработка/доставка не подтверждена.
- **Приоритет:** высокий.
- **Вопросы:** доставлено ли событие consumer'у? Есть ли dead-letter/retry? Почему нет лога recovery?

## F-04 — Dependency risk classification

- **Факт:** policy facts `changes_shared_dependency=true` для сгенерированного `Cargo.lock` без новых зависимостей; risk повышен до HIGH.
- **Контракт:** `agent-execution-policy` / risk-v1; `repo-agent-run-action-budget`.
- **Влияние:** обычная генерация lockfile требует human approval и замедляет managed-исполнение.
- **Подтверждённость:** высокая.
- **Приоритет:** средний.
- **Вопросы:** считать ли lockfile shared dependency, если `Cargo.toml` не менялся и новых пакетов нет?

## F-05 — Public API classification

- **Факт:** добавление `pub fn sum` классифицировано как `changes_public_api=false`.
- **Контракт:** risk-v1 facts (`agent-execution-policy`).
- **Влияние:** risk-факты не отражают публичную поверхность; возможна недооценка API-изменений.
- **Подтверждённость:** высокая для данного случая; общая семантика не проверена.
- **Приоритет:** низкий/средний.
- **Вопросы:** что считается public API для Rust-библиотеки и как это связано с `changes_public_api`?

## F-06 — Required checks and risk escalation

- **Факт:** decision reasons: `shared dependency impact`, `target branch requires checks`; `required_check_contexts=["agent/validate"]`; risk HIGH.
- **Контракт:** branch protection (`agent-run-action-scoped-protection`, `repo-scoped-agent-path-policy`), merge gate.
- **Влияние:** наличие обязательной проверки само повышает риск записи, даже если изменение безобидно; это может увеличивать human approval нагрузку.
- **Подтверждённость:** высокая для факта; архитектурная необходимость — вопрос.
- **Приоритет:** средний.
- **Вопросы:** должен ли required check повышать risk class или только требовать check после записи?

## Сопоставление с `openspec/project.md`

- `managed-agent-operability` — managed execution и стоимость; F-01/F-02/F-03.
- `agent-profiles-and-access` — grants/approval/audit; F-02.
- `agent-run-action-scoped-protection` — branch protection/required checks; F-06.
- `repo-agent-run-action-budget` — risk/action budget; F-04/F-05.
- `scenario-evidence-contract` — доказательство задачи, а не модели; F-01/F-03 (terminal evidence).
- `agent-coding-iteration` (archive) — checkpoint/continuation; F-01/F-03.

Новые change'и не создавать; приоритеты roadmap не менять. Эти findings — вход для отдельного
архитектурного решения владельца.
