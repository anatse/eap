# Тест доказательства для нового API: заглушки на стадии write_test (write-test-stubs)

## Why

Задача, которая вводит новое объявление (функцию, метод, тип), не может получить красный тест по правилам стадии `write_test`: тест обязан сослаться на то, чего ещё нет, а инструкция стадии запрещает менять что-либо, кроме теста («change nothing else», `apps/agent-controller/src/worker.rs`, `WRITE_TEST_STAGE_INSTRUCTION`). Rust-тест, ссылающийся на отсутствующую функцию, не компилируется, и `prove_red` отвечает классом `compile_error`, а не красным (REQ-ACI-015: красный — запущен хотя бы один тест и хотя бы один упал).

Подтверждение живым прогоном (2026-11-01, A/B `context-ab-eval` 4.1, песочница `ab-peb15`, модель `deepseek-v4-flash`):

- Попытка `ed78a3c9`: `write_test` назвал тест `mcp_propose_file_change_append_records_the_push_event_so_the_new_head_gets_the_push_checks`, `prove_red` дал `compile_error`: `error[E0425]: cannot find function `handle_for_test` in module `crate::architecture_conformance_trigger`` (`apps/server/src/tests/mcp_tools_tests.rs:1216`). Модель вызвала функцию, которой нет, и по инструкции не могла её объявить.
- Ранее в 34 попытках A/B два `compile_error` на `prove_red` по той же причине (`4daad857`: `transition_review_task_with_identity` не найден; `c4ece4e1`).
- Отчёт Opus-субагента по расследованию A/B (2026-11-01) отнёс это к пункту «красный тест для нового API», решение за пользователем. Пользователь 2026-11-01 выбрал вариант A: разрешить `write_test` добавлять заглушки.

Решение ACI28 (`openspec/changes/agent-coding-iteration/design.md`, раздел 12) явно не проверяет по файлам, что стадия «не трогает код продукта»: «в Rust тесты живут в тех же файлах». Красность по поведению проверяет `prove_red`. Поэтому заглушки укладываются в уже принятую модель проверки.

## What changes

- Capability `agent-coding-iteration`: два новых требования (REQ-ACI-031, REQ-ACI-032).
  - Стадия `write_test` MAY объявлять в коде продукта только то, без чего названный ею тест не собирается, и только с телом, которое при вызове падает (`todo!()`, `unimplemented!()`, `raise NotImplementedError`, `throw new Error("not implemented")`). Поведение в заглушку MUST NOT попадать.
  - Урок следующей попытке после `compile_error` на `prove_red` называет причину (тест ссылается на отсутствующее объявление) и разрешает заглушку.
- Код последующей реализации: текст `WRITE_TEST_STAGE_INSTRUCTION` и урок класса `compile_error` в `apps/agent-controller/src/worker_context.rs` / `worker.rs` (горячая зона: каждая правка `worker.rs` только с ok пользователя).
- Не входит: проверка платформой по файлам, что в продуктовых файлах только заглушки (ACI28 отверг проверку по файлам; ложное «зелёное» ловит `prove_red`); новый класс сбоя; изменение `plan`/`edit` стадий.

## Impact

- Capability: `agent-coding-iteration` (дельта: ADDED REQ-ACI-031, REQ-ACI-032).
- Код: `apps/agent-controller/src/worker.rs` (инструкция стадии), урок попытки (`worker_context.rs`). Миграций и новых классов нет.
- Риск: модель вместе с заглушкой напишет реализацию; тогда тест зелёный и попытка получает `test_not_red` (REQ-ACI-015), то есть защита та же, что у ACI28.
- Зависимости: нет; независим от `context-ab-eval`, но снимает блокер его задачи 4.1 (живой прогон `peb15`/`mar12`).
