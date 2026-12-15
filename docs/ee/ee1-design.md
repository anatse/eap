# EE-1 Detailed Design — Unified Validation and Acceptance Evidence

Статус: design, ожидает Owner Design Acceptance. Реализация — HOLD.

## 1. Четыре класса идентичности

1. **Build identity** — repository, candidate SHA, toolchain, target, features, build configuration,
   параметры изоляции. Ключ совместимой сборки.
2. **Verification workload identity** — candidate, конкретный набор проверок (test identities),
   execution configuration. Ключ физического исполнения и deduplication. Scenario в ключ не входит.
3. **Individual verification result identity** — execution ID, package, test target, fully qualified
   test identity, attempt, фактический outcome. Outcome — факт конкретной попытки, а не причина
   создания новой идентичности той же попытки.
4. **Acceptance evidence identity** — canonical scenario identity, normative fingerprint, verification
   binding, candidate SHA, ссылки на trusted results.

Deduplication физического исполнения и идемпотентность projection — разные механизмы.

## 2. Три уровня оптимизации

A. **Reuse** trusted individual results общего suite (та же build identity + тот же test identity на
   exact SHA — evidence проектируется из suite, отдельный Job не создаётся).
B. **Grouping**: недостающие совместимые проверки объединяются в минимальное число workloads с
   минимальным числом compilation phases; частичное пересечение требуемых identities учитывается —
   не запускать workload целиком, если часть уже выполнена или исполняется в совместимом контексте.
C. **Deduplication** planned/queued/running: durable intent по workload identity, идемпотентность
   существующими механизмами (durable intent, reconciliation), не in-memory lock. Состояния:
   planned, queued, running, succeeded, failed, cancelled, timed_out, lost, unknown.

## 3. Unified Verification Planner

Перед запуском validation строится единый план: standard checks + acceptance obligations +
verification bindings + уже выполненные/исполняемые совместимые results. Если running suite
ожидаемо покрывает требуемый identity — новый Job не создаётся. После завершения suite
используются фактические trusted results; запускается только недостающее (одним совместимым
workload). Expected coverage — только для планирования, не evidence.

## 4. Trusted result ingestion

Предпочтительное решение: версонируемый structured result manifest, формируемый доверенным
validation runner (platform-controlled sidecar/step), а не парсинг stdout кандидата.

- **Trust boundary**: candidate-controlled код не участвует в сборе результатов. Manifest создаёт
  runner вне доверия к выводу тестов; JSON/execution ID сами по себе доверенности не создают.
- Состав manifest: schema version, execution id, candidate SHA, фактическая конфигурация
  (toolchain/target/features/filters/env), package, test target, fq test identity, status
  (passed/failed/ignored/skipped), duration, attempt, complete flag, producer provenance,
  integrity (хеш manifest, привязка к execution record).
- Не доказывается содержательная корректность assertions — это ответственность specification,
  verification design и review. Runner доказывает только факт исполнения и исход конкретной попытки.
- Изучение форматов актуального Rust toolchain (libtest JSON output и альтернативы) — первый
  implementation slice; новый runner не выбирается до проверки совместимости.
- Zero-test success (дефект c06907bb) закрывается: evidence не создаётся при 0 тестов,
  отсутствии/фильтрации/ignored ожидаемого identity, failed, cancelled/timed_out, incomplete
  collection, невалидной provenance.

## 5. Acceptance projection

Детерминированная проекция trusted results на obligations. Сохраняются exact candidate SHA,
canonical scenario identity, normative fingerprint, binding, trusted producer, фактическая
конфигурация, ссылки на individual results. Конфликты/retry: произвольный passed attempt не
достаточен — действует retry/acceptance policy; предыдущий failed сохраняется (не скрывается);
historical records неизменны. Cross-SHA reuse вне scope EE-1.

## 6. Merge Gate и UI

Расширение existing authoritative server Merge Gate (не отдельный evaluator): единое объяснение
satisfied / pending / running coverage / missing / failed / stale / incompatible по obligations.
Связано с дефектом 21dcc54c (MCP/server inconsistency) — владелец и агент видят одно состояние.
UI — развитие существующего MR interface (executions, actual results, coverage, reused evidence,
предотвращённые дубликаты), без отдельного dashboard.

## 7. Специализированные проверки

Browser E2E, migration clean/upgrade, live environment, external CI, security, performance,
deployment verification, human acceptance сохраняют собственный lifecycle. Не сводить всё к unit tests.

## 8. Acceptance criteria EE-1

Основной измеримый критерий: уже успешно выполненная совместимая проверка на том же exact candidate
SHA не исполняется повторно без обоснованной причины; before/after на воспроизводимом SDEL-кейсе
(ноль повторных совместимых test executions, ноль acceptance pods при полном покрытии suite,
отсутствие повторных холодных сборок, сохранение всех required obligations, exact-SHA evidence,
неослабленный fail-closed Merge Gate).

Обязательные регрессии: workspace suite подтверждает несколько obligations; один result — несколько
scenarios; scenario — несколько results; running/scheduled совместимый execution предотвращает
дублирование; repeated/concurrent request идемпотентны; zero-test/missing/ignored/skipped/failed не
создают successful evidence; несовместимые конфигурации не объединяются; недостающая проверка
исполняется отдельно (батчем); смена SHA инвалидирует актуальность; historical сохраняется;
специализированные проверки сохраняют lifecycle; restart controller не создаёт дубликаты;
CAG protections и fail-closed Merge Gate сохраняются; повторная компиляция исключается при
доказанной совместимости; два scenarios с одним binding не создают два intents; scheduler'ы не
запускают одну проверку одновременно; завершённый suite отдаёт individual results projection;
fake candidate output не создаёт evidence; incomplete collection не выдаётся за полную.
