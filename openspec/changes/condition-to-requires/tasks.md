# Задачи

Ф2 архитектуры v2, пятый срез. Перед реализацией каждой задачи: claim → Agent Run → focused red на реальном артефакте → green → trace (REQ-AWA). Сборки — `TMPDIR` на `/home`.

## 0. Решения

- [x] 0.1 Получить ответы пользователя по CTR-D1…CTR-D4 и записать их в `design.md` как принятые (Opus; без зависимостей; ловушка: рекомендация записана как принятое решение без ответа) Сделано: CTR-D1…CTR-D4 приняты пользователем 2026-10-28 по рекомендациям (D1 вариант B, D2…D4 вариант A), записаны в `design.md`.

## 1. Согласованность

- [x] 1.1 Красный тест: определение с `condition: dev_verified` у прямого перехода без `requires` принимается при публикации (Sonnet; зависит от 0.1; REQ-CTR-007; доказательство: красный на `master` по верной причине — определение принято, а не сломана фикстура; ловушка: тест на строке, не прошедшей `parse_product_process`). Сделано: тест `a_label_that_names_a_waited_for_fact_needs_the_matching_requires` в `crates/spec/src/product_process.rs` красен на `master` на реальном документе: определение с меткой `checks_passed`, `dev_verified` или `review_resolved` без `requires` принимается («must be refused»), а не сломана фикстура (прочие метки получают `requires`, документ разбирается).
- [x] 1.2 Проверка согласованности в `validate_product_process` для трёх условий (Sonnet; зависит от 1.1; REQ-CTR-007; доказательство: тест 1.1 зелёный, условия `always`, `specification_approved`, `rework_requested` проходят без `requires`, мутация «проверять только одно условие» красная; ловушка: проверка срабатывает на `rework`-переходе или на условии, у которого нет вида Evidence). Сделано: проверка согласованности в `validate_product_process` (`checks_passed`→`validation_passed`, `dev_verified`→`dev_verified`, `review_resolved`→`review_approved`); тест 1.1 зелёный, мутация «не проверять `review_resolved`» красная, другой вид требования не подменяет нужный.

## 2. Определение

- [x] 2.1 `requires` у `checks_to_dev_verification`, `dev_verification_to_review`, `review_to_acceptance` в реальном определении (Sonnet; зависит от 1.2; REQ-CTR-008; доказательство: реальный файл проходит `parse_product_process`, тест импорта реального документа зелёный; ловушка: тест на копии документа в коде, а не на файле из `openspec/processes/`). Сделано: `requires` у трёх переходов в `openspec/processes/ai-product-lifecycle.yaml` вошли в тот же MR, что и 1.2: проверка отвергла бы определение без них. Тесты `spec` и `product_process` на реальном файле зелёные; `product_process_requires_tests.rs` и `product_process_tests.rs` переписаны под определение с готовыми `requires`.
- [x] 2.2 Сценарии `ai-product-lifecycle.scenarios.yaml`, «разрешён» и «заблокирован» на каждый из трёх переходов (Sonnet; зависит от 2.1; REQ-CTR-008; доказательство: убрать один сценарий — `make lint` красный с названием перехода; ловушка: сценарий «заблокирован» держится на `agent.reported`, который и так ничего не закрывает). Сделано: `openspec/processes/ai-product-lifecycle.scenarios.yaml`: семь сценариев на три перехода; убрал сценарии «заблокирован» для `review_to_acceptance` — `xtask lifecycle-test` красный с названием перехода; вернул — зелёный. Вошла в тот же MR, иначе `make lint` красный между мержами.
- [ ] 2.3 Человеческое ревью на реальном определении: `review_to_acceptance` с `requires: review_approved` отказывает без строки одобрения и проходит с ней; наблюдаемая стадия не блокируется (Sonnet; зависит от 2.1; REQ-CTR-009; доказательство: красный тест на реальном маршруте, мутация «применять требование на наблюдаемой стадии» красная; ловушка: исполнение, начатое до EVP, не имеет строки Evidence).

## 3. Стенд

- [ ] 3.1 После деплоя `list_product_process_definitions` показывает `requires` у трёх переходов; `get_backend_build_info` называет сборку с кодом (Sonnet; зависит от 2.2, 2.3; REQ-CTR-008; доказательство: ответ MCP в `evidence/`; ловушка: стенд не пересобран).
