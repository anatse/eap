# Задачи

Ф2 архитектуры v2, шестой срез. Перед реализацией каждой задачи: claim → Agent Run → focused red на реальном артефакте → green → trace (REQ-AWA). Сборки — `TMPDIR` на `/home`.

## 0. Решения

- [ ] 0.1 Получить ответ пользователя по CBC-D1 и CBC-D2 и записать как принятые в `design.md` (Opus; без зависимостей; ловушка: рекомендация записана как принятое без ответа)

## 1. Проверка определения

- [ ] 1.1 Красный тест: определение с `condition: checks_passed` и `requires: validation_passed` принимается (или без `check_passed` отвергается неверно) на `master` (Sonnet; зависит от 0.1; REQ-CTR-010; доказательство: красный на `master`, ошибка называет переход и вид)
- [ ] 1.2 Ветка `ChecksPassed` в `validate_product_process` ждёт `check_passed` (Sonnet; зависит от 1.1; REQ-CTR-010; доказательство: тест 1.1 зелёный, мутация обратно на `validation_passed` красная)

## 2. Определение

- [ ] 2.1 `checks_to_dev_verification` объявляет `check_passed` для `architecture/conformance` и `spec/traceability`; фикстуры и тесты `requires` переведены (Sonnet; зависит от 1.2; REQ-CTR-011; доказательство: реальный файл проходит проверку, `cargo test` по затронутым тестам)
- [ ] 2.2 Сценарии «разрешён» (оба контекста) и «заблокирован» (без одного) для `checks_to_dev_verification` (Sonnet; зависит от 2.1; REQ-CTR-011; доказательство: убрать сценарий или контекст — `make lint` красный)

## 3. Стенд

- [ ] 3.1 После деплоя `list_product_process_definitions` показывает два `check_passed` у перехода, а ответ «почему разрешено» на реальном коммите называет их выполненными (Sonnet; зависит от 2.2; REQ-CTR-011; доказательство: вывод `list_evidence` и ответа)
