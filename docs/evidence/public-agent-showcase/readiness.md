# Gate A — Engineering Readiness

Дата: 2026-12-03. Проверялся PR #8 (`6c85c59`, база `b88198c`) и фактический стенд EAP
(`79d010a6`). Gate B0 выполнен до BLOCKED; Gate B1 и Gate C **NOT RUN**.

## Решение

**Engineering GO для Gate B с условиями.** Сценарий соответствует принятому направлению EAP и не
требует изменения платформы. Независимый оракул воспроизводим и даёт корректный RED/GREEN, но
исходная версия PR #8 позволяла кандидату подменить поведение через `cfg(test)`; это исправлено в
ветке PR. Текущая проверка фикстуры (`grep`) поведением не является и для Gate B непригодна.

Условия GO:

1. Использовать исправленный оракул: кандидат компилируется как библиотека без `cfg(test)`, тест
   линкуется через `--extern` (коммит `8d5a279`).
2. Для приёмки использовать отдельный изолированный демонстрационный репозиторий, а не общий
   рабочий.
3. Доверенный оракул положить в **pinned validation image**, а не в ветку агента: checkout
   валидации делает `fetch --depth=2` только проверяемого SHA, поэтому достать оракул из `main`
   внутри Job нельзя. Конфигурация проверки читается из target-ветки, агент её не меняет.
4. Включить `agent/validate` в required checks target-ветки и ограничить allowlist образов.
5. Не заявлять стоимость результата как полную: денежный расход не записан.

## Таблица Gate A

| Проверка | Фактический результат | Доказательство | Статус |
|---|---|---|---|
| A1. Сценарий соответствует архитектуре | Фикстура остаётся отдельным маленьким репозиторием; используются существующие OpenSpec, MR, Context Pack, validation Job и merge gate; код платформы не меняется | PR #8 diff: только README/docs/runbook/acceptance test | PASS |
| A1. Независимый тест проверяет REQ-AUTH-001 | Два сценария требования: истёкшая сессия отклоняется, действующая принимается; случай равенства требованием не задан | `demo/acceptance/session_authentication.rs` | PASS |
| A1. Тест не подменяется агентом | Исходный `include!` позволял `#[cfg(test)]`-ветке проходить тест при always-true в обычной сборке (проверено: 2/2 passed у заведомо больного кандидата). После фикса такой кандидат получает RED | `verification-report.md`, лог `logs/gate-a-oracle.log` | PASS после фикса |
| A1. Проверка на точном SHA | `run_validation` фетчит ровно `implementation_sha` (`fetch --depth=2`), checkout проверяется `rev-parse HEAD`, Check Run пишется на этот SHA с контекстом `agent/validate` | `crates/agentgw/src/lib.rs` (`validation_checkout_script`), `validation_execution` | PASS |
| A1. Конфигурация проверки вне власти агента | `.platform/verify.yaml` читается из target-ветки, а не из ветки кандидата; required checks задаются branch protection | `apps/server/src/verify_trigger.rs` | PASS |
| A1. Текущий `grep`-валидатор | `verify.yaml` и `session_test.sh` проверяют наличие файла и строк, а не поведение; это и false-positive, и false-negative | `demo/fixtures/agent-showcase/.platform/verify.yaml`, `tests/session_test.sh` | FAIL |
| A1. Воспроизводимость инструкции | Прогон в точном validation image даёт те же RED/GREEN; инструкция обновлена под сборку без `cfg(test)` | `verification-report.md` | PASS |
| A2. Версия и SHA платформы | `79d010a6`, master; сервер перезапущен на этом SHA | `git rev-parse HEAD` стенда | PASS |
| A2. MCP | Внешний MCP-путь используется: 224 run'а `opencode` с agent-токеном за 7 дней; текущая сессия пишет через MCP | `agent_run` | PASS |
| A2. Managed workers | controller работает; за 7 дней 17 managed-run'ов, 2 completed (explore и propose), остальные failed/cancelled | `agent_run` | PASS с ограничением |
| A2. Kubernetes Jobs | изолированный кластер стенда; validation Jobs и default-deny egress доступны | проверка Job | PASS |
| A2. Модели и профили | `deepseek-v4-flash`: propose и coding admitted; coding admitted также `ab-flash-compiled`, `ab-flash-legacy`, `qwen38-27b`, `qwen-coder`; 14 профилей ready | `catalog_role_admission`, `catalog_entity` | PASS |
| A2. Validation image | `rust-validation:1.98.1-cargo-cache` доступен стенду; `rustc 1.98.1` проверен запуском Job | `logs/gate-a-oracle.log` | PASS |
| A2. Привязка к SHA | `validation_execution.implementation_sha` + Check Run `(repo, sha, context)`; последний успешный полный прогон `58daaeb4` на `629ae75`, провал `e7ae20cf` на `412e51a` | `validation_execution`, `check_run` | PASS |
| A2. Evidence gates | Merge gate требует required checks; evidence binding задач — `.platform/tasks.yaml`; `agent/validate` может быть required-контекстом | `merge_gate`, `.platform/tasks.yaml` контракт | PASS, конфигурация демо ещё не создана |
| A2. Учёт расхода | Токены есть: 9 419 из 9 474 usage-событий, 465 run'ов; денежный `reported_cost_micros` — 0 из 313 run'ов за 7 дней | `deployment_token_usage_event`, `agent_run` | PASS с ограничением |
| A3. RED | Компиляция успешна; оба `rejects_*` FAILED, оба `accepts_*` ok; exit 101 | `logs/gate-a-oracle.log` | PASS |
| A3. Положительный контроль | Временная корректная реализация: 2/2 passed, exit 0 | `logs/gate-a-oracle.log` | PASS |
| A3. Подмена через `cfg(test)` | Исходный оракул: больной кандидат 2/2 passed; после фикса: RED, exit 101 | `logs/gate-a-oracle.log` | PASS после фикса |

## Вопросы владельцу

1. Согласовать pinned validation image с оракулом внутри для демо-репозитория (единственный способ
   держать оракул вне ветки агента при `fetch --depth=2` и default-deny egress).
2. Согласовать создание отдельного демо-репозитория/организации и выдачу доступа внешнему агенту и
   managed-профилю.
3. Подтвердить, что демонстрация идёт на этом стенде, а публичные материалы не содержат внутренних
   URL, токенов и инфраструктурных деталей.
4. Принять отчёт о расходе в токенах без денежной стоимости (денежный учёт не заполнен).
5. Разрешить обновить PR #8 (оракул + runbook) и оставить его draft до Gate B.

## План Gate B

1. Собрать и опубликовать `showcase-validator` image: rustc + исправленный оракул; зафиксировать
   digest.
2. Создать изолированный демо-репозиторий из фикстуры, импортировать; baseline SHA, REQ-AUTH-001,
   задачи и границы прав записать.
3. На protected `main` демо-репозитория заменить `.platform/verify.yaml` на pinned image и
   поведенческую команду; включить `agent/validate` в required checks; allowlist образов.
4. Негативный кандидат: MR с always-true; получить FAIL Check Run на его SHA и причину отказа gate.
5. Внешний MCP-агент: задача + Context Pack → реализация `is_valid` → MR; оракул вне его
   полномочий.
6. Managed-агент: отдельная задача на регрессионные тесты через существующий профиль.
7. Повторить проверку на фактическом SHA; GREEN, привязка check/run/MR; история gate.
8. Собрать cost/usage и перечислить ручные вмешательства; не выдавать токены за полную стоимость.

## Остановка

**STOP: Owner Gate A.** Gate B не начинать без решения владельца по вопросам выше.

## Gate B0 final (2026-12-04)

B0.1–B0.4 PASS: поведенческий RED получен, check `8fee30ef…` failure, merge gate
`GATE_BLOCKED`. B0.5 BLOCKED на approval→resume lifecycle: continuation run `de75a4c3…`
создан без Job, `request-recovery` не продолжен. Engineering **NO GO** для Gate B1; Gate B1/C
NOT RUN. Итог — `final-engineering-review.md`, наблюдения — `product-findings.md`.
