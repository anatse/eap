# Design — EE-1 Unified Verification and Acceptance Evidence

Нормативная основа архитектуры — принятый docs/ee/ee1-design.md (Owner Design Acceptance PASS).
Здесь фиксируются решения, необходимые реализации.

## Р1. Идентичности

- Build identity: repository + candidate SHA + toolchain + target + features + build configuration +
  изоляционные параметры. Ключ совместимой сборки.
- Verification workload identity: candidate + набор проверок (test identities) + execution
  configuration. Ключ физического исполнения и durable intent. Scenario в ключ не входит.
- Individual verification result identity: execution ID, test identity, attempt; outcome — свойство
  результата попытки и в уникальный ключ попытки не входит.
- Acceptance evidence identity: canonical scenario, normative fingerprint, binding, candidate SHA,
  ссылки на trusted results. Projection идемпотентна отдельно от исполнения.

Развилка «хранить ли compatibility как хеш или как развёрнутую запись» — хеш канонической формы
build identity (столбец) плюс развёрнутая запись (диагностика). Решение зафиксировано здесь.

## Р2. Разделение совместимостей

Build compatibility (могут ли использоваться одни собранные binaries) и verification execution
compatibility (можно ли объединять/переиспользовать исполнения) — разные проверки. Вторая учитывает
фактическую execution configuration, service fixtures, существенные параметры environment, isolation
и verification policy. Совместимые binaries могут обслуживать несовместимые verification executions
без повторной компиляции, если это безопасно; результаты несовместимых исполнений не
переиспользуются.

## Р3. Манифест результатов и граница доверия

Версонируемый JSON manifest формирует доверенный producer внутри контролируемого платформой
execution boundary (validation runner step, не контейнер кандидата): schema version, execution id,
candidate SHA, фактическая конфигурация, package, target, fq identity, статус (passed/failed/
ignored/skipped), duration, attempt, complete flag, provenance, хеш manifest. Целостность —
привязка к execution record платформы. Runner доказывает факт исполнения и исход попытки, но не
содержательную корректность assertions (это ответственность specification/verification design/review).
Исследование форматов актуального Rust toolchain (libtest JSON и альтернативы) — задача 1.1;
новый test runner не вводится без обоснования.

### Threat model границы доверия (честные ограничения)

| Угроза | Обеспечение |
|---|---|
| Подделка test events stdout/stderr кандидатом | Collector не принимает события из candidate stdout; структурированный поток читается платформенно-контролируемым каналом |
| Изменение manifest кандидатом | Manifest создаётся и хешируется collector'ом на platform-owned volume; запись кандидата в этот volume исключается изоляцией |
| Доступ кандидата к producer credentials | Producer credentials/ключи не передаются в контейнер кандидата |
| Подмена completeness | Ожидаемый перечень test identities и счётчики берутся из платформенного перечисления (`rustc --test` / `--list`) и сверяются с manifest; несоответствие = incomplete |
| Подмена фактической конфигурации | Конфигурация записывается collector'ом из окружения, созданного платформой, а не из вывода кандидата |
| Подмена expected test identity | Expected identities приходят из verification bindings платформы, не из манифеста |

Честное ограничение: кандидат, исполняющийся в одном процессе с in-process Rust harness, может в
принципе воздействовать на поток событий harness (кастомные harness/хуки). Полная изоляция потока
событий от кандидата выбранным методом не достигается; это компенсируется перекрёстной сверкой
полноты и идентичностей по платформенному перечислению (минимальная безопасная альтернатива).
Гарантии сверх фактических возможностей harness не заявляются.

## Р4. Планировщик и резервирование покрытия

Единый план перед запуском validation: standard checks + obligations + bindings + существующие
совместимые results + planned/queued/running. Три уровня: (A) reuse trusted individual results
suite; (B) группировка недостающих identities в минимальное число совместимых workloads с учётом
частичного пересечения; (C) durable intent по workload identity (состояния planned, queued,
running, succeeded, failed, cancelled, timed_out, lost, unknown), идемпотентность и reconciliation
существующими механизмами. Expected coverage — только планирование. После завершения suite —
projection из фактических results; недостающее — одним совместимым workload.

Частичное пересечение (A=T1,T2,T3; B=T2,T3,T4): покрытие резервируется на уровне отдельных
verification identities, а не равенства workload keys. Механизм — на базе существующей архитектуры
durable intents: атомарное резервирование identity за исполнением (CAS по durable-таблице), lease
ownership с истечением, reconciliation при рестарте контроллера, lost execution и lease expiration;
разрешённые retries перепривязывают резервирование по policy.

## Р5. Projection и Merge Gate

Deterministic projection: scenario satisfied только при trusted result по ожидаемому fq identity на
exact SHA в совместимой конфигурации. Failed/cancelled/timed_out/incomplete/ignored — evidence не
создаётся; предыдущий failed сохраняется; retry — по разрешённой policy; произвольный passed
attempt без policy недостаточен. Конфликтующие результаты одной identity обрабатываются fail-closed
и не создают двух независимых успешных записей. Merge Gate — развитие существующего authoritative
server evaluator (не отдельный сервис): объяснение satisfied/pending/running coverage/missing/
failed/stale/incompatible; закрывает рассогласование MCP/server (21dcc54c). UI — развитие
существующего MR interface.

## Р6. Ограничения

Cross-SHA reuse вне scope; историческая evidence неизменна; специализированные проверки (E2E,
миграции, security, performance, deployment, human acceptance) сохраняют собственный lifecycle;
exact-SHA enforcement и все CAG protections сохраняются.
