## Purpose

Разделить подтверждение OpenSpec change по его происхождению: внутренний intent/spec диалог требует предварительного approval точной версии, внешний proposal подтверждается review и merge MR.

## ADDED Requirements

### Requirement: Внутренний proposal запускается только после точного approval
<!-- id: REQ-CAA-001 -->

Платформа MUST требовать approval человеком текущей пары intent/spec SHA до создания или dispatch proposal-задачи для change, подготовленного из внутреннего intent/spec диалога. Approval MUST быть записан как typed conversation action человеком и MUST совпадать с текущими версиями. При изменении intent или spec платформа MUST требовать новое approval до запуска proposal-задачи.
Источник: message:1

#### Scenario: Proposal запуск без approval
<!-- acceptance: required -->
<!-- verify: context=ci/change-adoption-approval-proposal-gate; command=cargo test --locked -p server asking_for_a_proposal_requires_exact_approval_and_creates_one_linked_task -->
- **WHEN** человек просит запустить proposal из внутреннего intent/spec диалога без approval текущих SHA
- **THEN** proposal-задача не создаётся и не dispatch-ится

#### Scenario: Approval относится к точной версии
<!-- acceptance: required -->
<!-- verify: context=ci/change-adoption-approval-proposal-gate; command=cargo test --locked -p server a_proposal_request_needs_exact_human_approval_before_rest_or_mcp_queues_work -->
- **WHEN** intent или spec меняется после approval
- **THEN** старое approval не позволяет создать или dispatch proposal-задачу

### Requirement: Внешний change подтверждается merge MR без искусственного диалога
<!-- id: REQ-CAA-002 -->

Для change без внутреннего intent/spec conversation provenance платформа MUST NOT создавать conversation session или требовать conversation approval. Review и merge MR MUST быть подтверждением человека. Принятый MR считается относящимся к change, только если его first-parent diff изменил `openspec/changes/<slug>/tasks.md`; посторонний MR MUST NOT подтверждать этот change и MUST NOT становиться source pin. Если последний импортированный commit — merge-коммит постороннего MR, adoption MUST выбрать последний подходящий merged MR, а при его отсутствии — сохранить `created_from_sha` как push-import pin. Adoption MUST закрепить tasks.md на merge commit такого MR и MUST сверить материализуемый список задач с содержимым этого commit. Изменения tasks.md вне принятого merge snapshot MUST блокировать adoption до следующего review и merge MR. Исторический импорт из обычного push без MR MUST сохранять `created_from_sha` как pin и MUST NOT приписывать этому пути approval MR. REST и MCP MUST применять одинаковую классификацию и выбор source pin. Платформа MUST NOT создавать synthetic approvals.
Источник: message:1

#### Scenario: Внешний proposal принимается по merge MR
<!-- acceptance: required -->
<!-- verify: context=ci/change-adoption-approval-external-pin; command=cargo test --locked -p server spec_adoption_preview_tests::a_merged_external_proposal_uses_its_merge_commit_without_approval -->
- **WHEN** change без внутреннего conversation provenance содержит задачи из proposal MR, прошедшего review и merge
- **THEN** adoption использует merge commit этого MR как source pin
- **AND** conversation session не создаётся и conversation approval не требуется

#### Scenario: Внешний tasks.md изменён после принятого merge
<!-- acceptance: required -->
<!-- verify: context=ci/change-adoption-approval-external-pin; command=cargo test --locked -p server spec_adoption_preview_tests::a_merged_external_proposal_uses_its_merge_commit_without_approval -->
- **WHEN** tasks.md отличается от содержимого выбранного merge commit и для изменения нет более позднего принятого MR
- **THEN** adoption блокируется с source_out_of_sync
- **AND** платформа не материализует неподтверждённые строки задач

#### Scenario: Посторонний merge не подтверждает tasks.md change
<!-- acceptance: required -->
<!-- verify: context=ci/change-adoption-approval-external-pin; command=cargo test --locked -p server spec_adoption_preview_tests::a_later_unrelated_merge_does_not_become_the_source_snapshot -->
- **WHEN** импортированный SHA является merge-коммитом постороннего MR, first-parent diff которого не менял tasks.md этого change
- **THEN** adoption не использует этот MR как source pin
- **AND** источником остаётся последний merged MR, изменивший tasks.md, либо created_from_sha для push-import без MR

#### Scenario: Legacy push-import сохраняет исходный pin
<!-- acceptance: required -->
<!-- verify: context=ci/change-adoption-approval-external-pin; command=cargo test --locked -p server spec_adoption_preview_tests::a_legacy_import_without_merge_request_keeps_its_created_from_pin -->
- **WHEN** change импортирован обычным push-коммитом без связанного MR
- **THEN** adoption проверяет tasks.md на created_from_sha без synthetic approval
- **AND** материализует только задачи из этого commit

#### Scenario: REST и MCP применяют одинаковый источник
- **WHEN** один change проверяется через REST и MCP adoption
- **THEN** обе поверхности выбирают одинаковый source pin и возвращают одинаковый blocker либо одинаковый набор задач