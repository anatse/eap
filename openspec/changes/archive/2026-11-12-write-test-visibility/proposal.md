> **Архив, 2026-11-12** (proof-driven-delivery, задача 2.3). REQ-ACI-033 слит в `openspec/specs/agent-coding-iteration/spec.md` вместе с дельтой `agent-coding-iteration`.

# Видимость существующего объявления на стадии write_test (write-test-visibility)

## Why

Заглушки по REQ-ACI-031 покрывают только объявления, которых ещё нет. Живая попытка 2026-11-01 (A/B `context-ab-eval` 4.1, `peb15`, образ с `write-test-stubs`, попытка `7bf3ab1a`) показала второй случай того же класса: тест вызывает существующую функцию, закрытую для модуля, где лежит тест.

- `prove_red` дал `compile_error`: `error[E0603]: function 'handle' is private` (`apps/server/src/architecture_conformance_trigger.rs:105`, вызов в новом тесте `apps/server/src/tests/propose_append_push_event_tests.rs:119`).
- Модель на раунде 31 пыталась править этот продуктовый файл, но промахнулась с `old_string`, и раундов не осталось (журнал попытки, seq 139).
- Инструкция стадии (`WRITE_TEST_STAGE_INSTRUCTION`, `apps/agent-controller/src/worker.rs`) и урок после `compile_error` на `prove_red` (`crates/agent-controller/src/lesson.rs`) говорят только о несуществующих объявлениях.
- Пользователь 2026-11-01 решил расширить разрешение на видимость.

## What changes

- Capability `agent-coding-iteration`: одно новое требование REQ-ACI-033. Стадия `write_test` MAY расширить видимость существующего объявления ровно до той, что нужна названному тесту (`pub(crate)`, `pub(super)`, `export`), и ничего больше менять в нём MUST NOT. Урок после `compile_error` на `prove_red` MUST называть и этот случай.
- Код последующей реализации: текст `WRITE_TEST_STAGE_INSTRUCTION` (`worker.rs`, горячая зона) и урок в `lesson.rs`; заметки навыка `write-test` в каталоге модели (настройка, не код).
- Не входит: проверка платформой по файлам (как в ACI28 и REQ-ACI-031); изменение сигнатуры или тела существующего объявления.

## Impact

- Capability: `agent-coding-iteration` (дельта: ADDED REQ-ACI-033; дополняет REQ-ACI-031 и REQ-ACI-032 из change `write-test-stubs`).
- Код: `apps/agent-controller/src/worker.rs` (инструкция), `crates/agent-controller/src/lesson.rs` (урок). Миграций и новых классов нет.
- Риск: расширенная видимость остаётся в диффе MR. Тест падает по своей проверке, значит расширение не ломает защиту `test_not_red`; лишняя публичность видна ревьюеру.
- Зависимости: `write-test-stubs` (слит и принят).
