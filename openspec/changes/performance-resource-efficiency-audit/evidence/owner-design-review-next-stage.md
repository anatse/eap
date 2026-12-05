# Owner Design Review — следующий этап (HAR / ECI / Autonomy) — 2026-12-05

Основание: Owner Decision — Official Review of Risk Policy & Human Approval
Review; направления A Human Approval Reliability, B Execution Configuration
Integrity, C Agent Autonomy Policy (proposal `agent-autonomy-policy`), D Managed
Harness Effectiveness. Production implementation — HOLD.

## 1. Публичный GitHub — состояние

- **Канонический dogfood master**: `origin/master` = `16aa08277`
  (`Merge 'p0-3a-calibration-prep' into master`).
- **Публичный main** (`anatse/eap`): поднят до состояния master курируемым
  snapshot-коммитом `9f1b9a35e` (fast-forward от `da37b711`, без force).
  Публикуется: код/доки/спеки/`openspec` (включая `changes`). Корневой набор
  неизменён; публичные `CONTRIBUTING.md`/`SECURITY.md`/`README.ru.md` сохранены.
- **Исключено из публикации (безопасность):** `demo/evidence/**` (внутренние
  demo-артефакты; их не было в публичном репо) и файлы с именами
  credential/secret/password/.env/.pem/.key.
- **Research branch**: см. итоговый отчёт (ветка `research/p0-3a-calibration-prep`
  на публичном репозитории — snapshot только `openspec/changes/performance-resource-efficiency-audit`
  + `agent-autonomy-policy`, без истории dogfood; либо PR).

## 2. Карта существующих OpenSpec changes (релевантные)

- `agent-execution-policy` (принята): REQ-AEP-001/002/003 (allowlist путей,
  repo override, human approval из UI).
- `agent-run-action-scoped-protection` (активен): REQ-AEP-010/011 — `protected_branch`
  по действию; **не** трогает security/dependency HIGH.
- `repo-scoped-agent-path-policy` (архив): REQ-AEP-002 allowlist для LOW/MEDIUM.
- `managed-agent-operability` (активен): operability/UX; вероятный носитель HAR.
- `agent-native-sdd` (принята): risk facts (REQ-AGENT-SDD-014), trace.
- `managed-agent-execution` (активен): controller/Job lifecycle.
- `agent-work-continuity` (принята): checkpoint/continuation/recovery.
- `system-development-context` (активен, приоритет): пересечение с dispatch/runtime.
- `agent-autonomy-policy` (новый, этот этап): направление C.

## 3. Minimal plan — Human Approval Reliability (A, P0)

Носитель: предпочтительно `managed-agent-operability` (не новый change).
1. **Отображение:** per-run `GET …/policy-evaluations` отдаёт `approval_id`/`approved`
   (или UI использует `GET …/policy-evaluations/pending`, который уже исключает
   одобренные). `AgentActivityPage` скрывает/дизейблит одобренную evaluation.
2. **Подтверждение:** после approve — явное «решение сохранено» + перезагрузка
   состояния; кнопка неактивна для одобренной.
3. **Идемпотентность:** уже `ON CONFLICT DO NOTHING`; добавить UI-дедупликацию.
4. **Состояние после refresh:** derive from server (approval present), не из
   локального состояния.
5. **Показ:** action, `risk_class`, `reasons`, `facts`, `requested_paths`, diff и
   результаты обязательных проверок; `policy source` (repo/org/deployment).
6. **Approval ≠ continuation:** различать; при невозможности continuation —
   причина; `waiting_human` не показывать как `worker_failed`.
7. **Continuation:** после approval, если контракт разрешает (бюджет/конфигурация
   неизменны, fencing/checkpoint intact) — автоматический **идемпотентный**
   continuation intent (поверх существующего Agent Work Continuity; не новая
   система). Отдельная кнопка «Продолжить» — только при новом бюджете/конфигурации/
   разрешении. Запрещено: повтор действия, обход checkpoint verification/fencing,
   новая attempt без бюджета, повтор с изменившимися facts без новой оценки.
8. **История решений:** сохранять и показывать (timeline human_decision уже есть).

## 4. Execution Configuration Integrity (B, P0)

Исследовать/предложить (не реализовывать): pin runtime/profile+version/deployment+version/
image digest/advisor/budgets/max_attempts; preflight effective config до первого
model call; блок при недоступности согласованной конфигурации с причиной или новое
разрешение; авторезолвинг для незакреплённых задач сохраняется. Пересечение с
System Development Context и managed execution contracts — учесть. Принцип: явно
согласованная конфигурация не подменяется ослабляющей бюджет/engineering/security.

## 5. Текущий диагностический run 2df0fb10

Approval владельца зарегистрирован (`human_decision` 17:36:14). Повторное approval
не создавать. Continuation **не инициировать** (deployment без согласованного
token budget). Новые benchmark runs не запускать. Checkpoints/evidence сохраняются
по retention. Безопасные варианты: (a) оставить как есть; (b) владелец создаёт
явный continuation с утверждённым бюджетом после ECI; (c) закрыть run как
принятый/отклонённый человеком без исполнения.

## 6. Решения владельца

См. `openspec/changes/agent-autonomy-policy/design.md` §10.

## 7. Пересечения с активными changes (не дублировать; предпочитать завершение существующих задач)

Проверено на `origin/master` = `16aa08277`. Все шесть направлений существуют.

- **managed-agent-operability** (активен, часть задач done): уже предусматривает
  durable-диагностику ожидания/старта, безопасные cancel/retry/requeue и human
  recovery command с CAS/requeue (task 3.1), adoption с preview/approval.
  **Носитель для HAR (A).** Расширить существующие задачи: отображение
  policy-approval (одобрено vs pending), явное подтверждение, идемпотентный
  continuation после approval поверх checkpoint/recovery. Новый HAR-change не
  заводить.
- **managed-retry-handoff** (активен): урок/передача результата предыдущей попытки
  (в т.ч. для operations-change run'ов), advisor по провалу, цепочка `test_not_red`.
  **Носитель для D (Managed Harness Effectiveness).** Наши исторические
  `test_not_red`/`write_test named no evidence test` ложатся сюда — завершать
  существующие задачи, не изобретать механизм.
- **long-run-grant-and-advisor-reachability** (активен): grant короче run, advisor
  недостижим, evidence-red. Пересекается с continuation (run дольше токена) и
  анализом advisor. ECI-pinning (B) и advisor-наблюдения ссылаются сюда.
- **model-deployment-token-budget** (активен/принят): token limit + скользящее окно,
  резерв токенов на deployment, замена резерва фактическим usage, usage обязателен
  при включённой квоте. **Носитель для B (ECI) в части token/usage/limits** —
  расширять, не реализовывать заново.
- **agent-run-action-scoped-protection** (активен, REQ-AEP-010/011): `protected_branch`
  вычисляется по действию. **C (Autonomy Policy) строится поверх**, не дублирует.
- **repo-agent-run-action-budget** (активен): action budget на репозиторий —
  переиспользовать в матрице C.
- **system-development-context** (активен, приоритет): идентичность линии
  разработки; adoption/approval/execution/resume привязаны к конкретному change.
  Continuation и autonomy policy обязаны использовать существующую привязку change,
  не параллельную модель идентичности.
- **agent-execution-policy** (принята, REQ-AEP-001/002/003): C расширяет.

**Вывод:** новый change только `agent-autonomy-policy` (C). Направления A/B/D —
завершение задач существующих changes (`managed-agent-operability`,
`managed-retry-handoff`, `long-run-grant-and-advisor-reachability`,
`model-deployment-token-budget`). Дублирующих механизмов не создавать.

## 8. Публичный CI — зарегистрировано

GitHub issue: https://github.com/anatse/eap/issues/11 — CI run 47550254480 не может
поднять dev stack: `docker.io/minio/minio:latest` → `pull access denied`. Отнесено к
направлению публичного демостенда/воспроизводимого развёртывания (нужен публично
pull-able MinIO image/digest, без зависимости от `minio/minio:latest`).
