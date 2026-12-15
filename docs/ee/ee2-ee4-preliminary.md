# EE-2 / EE-3 / EE-4 — Preliminary Design Inventory

Статус: предварительные дизайны по результатам измерений; реализация HOLD.

## EE-2 Context Efficiency and Asynchronous Execution

- Context inventory: измерить фактические доли system instructions, tool schemas, Skills, task/OpenSpec
  context, предыдущих responses (база — Context Fabric experiments; cache key зависит от
  tools/tool_choice — проверить актуальность на текущем tool surface).
- Response compaction: компактные tool responses с сохранением identity/status/outcome/reason codes/
  diff/next action/durable reference; полный результат доступен по запросу; compaction не скрывает
  ошибки, blockers, partial success, unknown, provenance; совместимость существующих MCP clients.
- Async execution: устранение model-driven polling — durable execution handle, checkpoint при
  отсутствии полезной работы, продолжение по событию завершения; использовать существующий managed
  execution lifecycle, без второй durable queue. Проверить официальную спецификацию MCP Tasks
  (редакция 2026-07-28 — не подтверждена без проверки) как adapter над lifecycle EAP.
- Continuous execution: различать инкремент/инженерную ошибку/инфраструктурную ошибку/ожидание/
  бюджет/human-only/архитектурное решение/завершённый этап; durable checkpoint + разрешённая
  continuation policy; ownership fences, holds и budgets сохраняются.

## EE-3 Progressive MCP, Skills, Code Mode

Три режима на едином canonical tool registry и существующем policy enforcement (без второго реестра,
схем, authorization rules и execution lifecycle): A Direct MCP, B Progressive discovery
(discover/describe/invoke/execute — названия предварительные), C Code Mode. Скрытие схемы — не
механизм безопасности: проверка доступа на каждом вызове. Skills — развитие agent-tool-skills,
skill-sets, model-skill-binding, Worker Profiles; role segmentation с минимально необходимой
специализацией. Code Mode: композиция разрешённых операций, компактный structured output, лимиты
CPU/memory/deadline/budget/cancellation, per-invocation provenance, explicit partial outcomes;
запрещены прямой доступ к production DB, credentials, неконтролируемая сеть, обход scope/holds/
Merge Gate/human approvals. Pilot — read-only после Design Acceptance. Сравнительная оценка
Direct/Progressive/Code Mode на одинаковых задачах; Code Mode не считается эффективным до evidence;
платные эксперименты HOLD.

## EE-4 Hybrid Local/Cloud Model Routing

Переиспользовать Model Gateway, Model Deployments, Worker Profiles, role admission, Skill Sets,
budgets, usage ledger, historical outcomes — без второго router. Классы работы (гипотезы):
локальные модели — ограниченные коррекции, fixtures, разбор логов, шаблонные тесты; мощные —
проектирование, декомпозиция, нетривиальная диагностика, high-stakes рефакторинг. Routing по
task class, capabilities, role, observed effectiveness, isolation, context requirements, budget,
latency, historical acceptance rate, ожидаемой стоимости принятого изменения. Сохранить
Auto/Partial Pin/Full Pin/requested/resolved/immutable run configuration; silent fallback запрещён;
escalation — только по явной policy; смена исполнителя сохраняет checkpoint и выполненную работу.

## Открытые вопросы для Design Acceptance

1. EE-1: подтверждение выбранного механизма structured results актуального Rust toolchain (slice 1).
2. EE-2: гранулярность compaction и её влияние на prompt caching (сравнительные измерения).
3. EE-3: выбор минимального безопасного механизма Code Mode после аудита; состав read-only pilot.
4. EE-4: критерии класса задачи и policy escalation.
