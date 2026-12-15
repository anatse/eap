# Design — EE-1 Unified Verification and Acceptance Evidence

Нормативная основа архитектуры — принятый docs/ee/ee1-design.md (Owner Design Acceptance PASS).
Здесь фиксируются решения, необходимые реализации.

## Р1. Идентичности

- Build identity: repository + candidate SHA + toolchain + target + features + build configuration +
  изоляционные параметры. Ключ совместимой сборки.
- Verification workload identity: candidate + набор проверок (test identities) + execution
  configuration. Ключ физического исполнения и durable intent. Scenario в ключ не входит.
- Individual verification result identity: execution ID, package, test target, fully qualified test
  identity, attempt, outcome.
- Acceptance evidence identity: canonical scenario, normative fingerprint, binding, candidate SHA,
  ссылки на trusted results. Projection идемпотентна отдельно от исполнения.

Развилка «хранить ли compatibility как хеш или как развёрнутую запись» — хеш канонической формы
build identity (столбец) плюс развёрнутая запись (диагностика). Решение зафиксировано здесь.

## Р2. Манифест результатов

Версонируемый JSON manifest формирует доверенный producer внутри контролируемого платформой
execution boundary (validation runner step, не контейнер кандидата): schema version, execution id,
candidate SHA, фактическая конфигурация, package, target, fq identity, статус (passed/failed/
ignored/skipped), duration, attempt, complete flag, provenance, хеш manifest. Целостность —
привязка к execution record платформы. Runner доказывает факт исполнения и исход попытки, но не
содержательную корректность assertions (это ответственность specification/verification design/review).
Исследование форматов актуального Rust toolchain (libtest JSON и альтернативы) — задача 1.1;
новый test runner не вводится без обоснования.

## Р3. Планировщик

Единый план перед запуском validation: standard checks + obligations + bindings + существующие
совместимые results + planned/queued/running. Три уровня: (A) reuse trusted individual results
suite; (B) группировка недостающих identities в минимальное число совместимых workloads с учётом
частичного пересечения; (C) durable intent по workload identity (состояния planned, queued,
running, succeeded, failed, cancelled, timed_out, lost, unknown), идемпотентность и reconciliation
существующими механизмами. Expected coverage — только планирование. После завершения suite —
projection из фактических results; недостающее — одним совместимым workload.

## Р4. Projection и Merge Gate

Deterministic projection: scenario satisfied только при trusted result по ожидаемому fq identity на
exact SHA в совместимой конфигурации. Failed/cancelled/timed_out/incomplete/ignored — evidence не
создаётся; предыдущий failed сохраняется; retry — по разрешённой policy; произвольный passed
attempt без policy недостаточен. Merge Gate — развитие существующего authoritative server evaluator
(не отдельный сервис): объяснение satisfied/pending/running coverage/missing/failed/stale/incompatible;
закрывает рассогласование MCP/server (21dcc54c). UI — развитие существующего MR interface.

## Р5. Ограничения

Cross-SHA reuse вне scope; историческая evidence неизменна; специализированные проверки (E2E,
миграции, security, performance, deployment, human acceptance) сохраняют собственный lifecycle;
exact-SHA enforcement и все CAG protections сохраняются.
