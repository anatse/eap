# Условие `checks_passed` ждёт check runs, а не `validation.completed` (Ф2 архитектуры v2, шестой срез)

## Why

Решение CTR-D3 (`condition-to-requires`, в архиве) заменило метку `checks_passed` требованием `validation_passed`. Предпосылка решения оказалась неверной.

- Строку `validation.completed` пишет только `crates/metadata/src/validation_execution.rs` (около строки 409), когда устойчивое исполнение валидации доходит до терминального состояния. Исполнение запускает MCP-инструмент `validate_proposed_change` (`crates/agentgw/src/tools/change_write.rs`, `run_validation`). Стадия `checks` его не запускает: она лишь проекция check runs (`crates/spec/src/store.rs`, около 1618).
- Проверка на стенде 2026-10-28 (`list_evidence`): одна строка `validation.completed` (2026-10-26, коммит `3dd973dd…`, `repository_change_id: null`, к change'у не привязана) и много строк `check.completed`, которые пишет `mr_status_check` (контексты `architecture/conformance` и `spec/traceability`, `conclusion: success`).
- Итог: у обычного change'а `requires: validation_passed` на `checks_to_dev_verification` не закрывается никогда. На стадии `checks` это лишь наблюдаемое требование (EGT-D5), поэтому ничего не блокируется, но ответ «почему разрешено» постоянно говорит «открыто» о том, что на деле выполнено.

## What changes

- Capability `condition-to-requires` получает требования REQ-CTR-010 и REQ-CTR-011: условие `checks_passed` ждёт `check_passed` по именованным контекстам; реальное определение называет `architecture/conformance` и `spec/traceability`.
- Требование REQ-CTR-007 меняется в части условия `checks_passed`: вместо `validation_passed` — `check_passed`.
- Решение CTR-D3 пересматривается этим change'ом (решения CBC-D1, CBC-D2 в `design.md`). Выбор «вариант 1, оба контекста» дан пользователем 2026-10-28; развилка CBC-D1 вынесена на решение.
- Не входит: запуск валидации стадией `checks`, новые виды Evidence, живой запуск схемы 2 через три перехода.

## Impact

- Capability: `condition-to-requires` (изменение REQ-CTR-007, два новых требования).
- Код последующей реализации: проверка определения (`crates/spec/src/product_process.rs`, около 422), `openspec/processes/ai-product-lifecycle.yaml` и `.scenarios.yaml`, фикстуры `apps/xtask/fixtures/lifecycle/`, тесты `apps/server/src/tests/product_process_requires_tests.rs`, `product_process_tests.rs`, `apps/xtask/tests/lifecycle_test.rs`.
- Риск для чужих данных: определение другого репозитория с `condition: checks_passed` и `requires: validation_passed` перестанет проходить импорт, если CBC-D1 принят вариантом A.
- Зависимость: опирается на архивные `condition-to-requires` и `evidence-gated-transitions`.
