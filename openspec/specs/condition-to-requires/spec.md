# condition-to-requires Specification

## Purpose

Чтобы метка перехода не расходилась с тем, чего переход на самом деле ждёт: где у метки есть Evidence, переход объявляет `requires`, а реальное определение процесса проверяется сценариями `lifecycle-test`.

## Requirements

### Requirement: Метка перехода согласована с его requires
<!-- id: REQ-CTR-007 -->
Прямой переход с условием `checks_passed`, `dev_verified` или `review_resolved` MUST объявлять `requires` с видом, соответствующим условию (`check_passed`, `dev_verified`, `review_approved`). Определение, нарушающее это, MUST отвергаться при публикации с названием перехода и условия. Условия `always`, `specification_approved`, `human_acceptance`, `archived` и `rework_requested` этим требованием не затрагиваются.

#### Scenario: Метка без требования
- **WHEN** определение объявляет `condition: dev_verified` у прямого перехода без `requires`
- **THEN** публикация отвергается с названием перехода и условия

### Requirement: Реальное определение объявляет requires и имеет сценарии
<!-- id: REQ-CTR-008 -->
Определение `openspec/processes/ai-product-lifecycle.yaml` MUST объявлять `requires` у переходов `checks_to_dev_verification`, `dev_verification_to_review` и `review_to_acceptance` и MUST иметь рядом файл сценариев с одним сценарием «разрешён» и одним «заблокирован» для каждого из них; `xtask lifecycle-test` MUST проходить на нём.

#### Scenario: Убран сценарий
- **WHEN** из файла сценариев убран сценарий «заблокирован» для `review_to_acceptance`
- **THEN** `make lint` завершается ошибкой с названием перехода

### Requirement: Применение requires не меняется
<!-- id: REQ-CTR-009 -->
Добавление `requires` MUST NOT менять, на каких стадиях платформа применяет их как условие хода: на стадиях, которые двигает не код, ответ «почему разрешено» MUST по-прежнему называть требование наблюдаемым и не блокирующим. Переход `review_to_acceptance`, который исполняет код, MUST отказывать, если у коммита нет строки Evidence с одобрением человека.

#### Scenario: Наблюдаемая стадия
- **WHEN** у `dev_verification_to_review` объявлено `requires: dev_verified`, а Dev-проверки нет
- **THEN** платформа не блокирует стадию, а ответ называет требование открытым и наблюдаемым

### Requirement: Условие checks_passed ждёт check runs
<!-- id: REQ-CTR-010 -->
Прямой переход с условием `checks_passed` MUST объявлять хотя бы одно требование `check_passed`; требование `validation_passed` вместо него MUST отвергаться при публикации с названием перехода и условия, потому что `validation.completed` пишет только `validate_proposed_change`, а не стадия `checks`.

#### Scenario: Переход ждёт валидации
- **WHEN** определение объявляет `condition: checks_passed` и `requires: validation_passed` без `check_passed`
- **THEN** публикация отвергается с названием перехода и условия

### Requirement: Реальное определение называет контексты проверок
<!-- id: REQ-CTR-011 -->
Переход `checks_to_dev_verification` в `openspec/processes/ai-product-lifecycle.yaml` MUST объявлять `check_passed` для контекстов `architecture/conformance` и `spec/traceability`, а файл сценариев MUST содержать сценарий «разрешён» со строками обоих контекстов и сценарий «заблокирован», где одного контекста нет; `xtask lifecycle-test` MUST проходить.

#### Scenario: Убран один контекст
- **WHEN** сценарий «заблокирован» для `checks_to_dev_verification` убран из файла сценариев
- **THEN** `make lint` завершается ошибкой с названием перехода
