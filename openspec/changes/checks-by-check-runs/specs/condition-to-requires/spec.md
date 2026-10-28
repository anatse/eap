# condition-to-requires Specification

## MODIFIED Requirements

### Requirement: Метка перехода согласована с его requires
<!-- id: REQ-CTR-007 -->
Прямой переход с условием `checks_passed`, `dev_verified` или `review_resolved` MUST объявлять `requires` с видом, соответствующим условию (`check_passed`, `dev_verified`, `review_approved`). Определение, нарушающее это, MUST отвергаться при публикации с названием перехода и условия. Условия `always`, `specification_approved`, `human_acceptance`, `archived` и `rework_requested` этим требованием не затрагиваются.

#### Scenario: Метка без требования
- **WHEN** определение объявляет `condition: dev_verified` у прямого перехода без `requires`
- **THEN** публикация отвергается с названием перехода и условия

## ADDED Requirements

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
