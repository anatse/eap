# Утверждения Evidence о человеческих решениях (фаза Ф2 архитектуры v2, пятый срез)

## Why

Ф2 в `architecture-v2` требует «переходы только по доказательствам». Срезы `evidence-graph`, `evidence-gated-transitions`, `evidence-producers`, `condition-to-requires`, `checks-by-check-runs` и `release-why-allowed` закрыли проверки коммита, Dev-проверку и ревью. Два человеческих решения в Evidence не пишутся:

- **Одобрение спецификации.** Фиксируется планом исполнения: `spec_execution_plan.approved_proposal_commit_sha` (`crates/spec/src/store.rs`, `ensure_execution_plan`, вызов из `apps/server/src/proposal_adoption.rs`). Утверждения в Evidence нет.
- **Приёмка человеком.** Фиксируется строкой `repository_change_acceptance` или событием разговора (`apps/server/src/mvp_acceptance.rs`). Утверждения в Evidence нет.

Поэтому ответ «почему change слит и разрешён» (`release-why-allowed`) не может назвать ни одобрение спецификации, ни приёмку.

Первая версия этого change'а заводила виды `requires` `spec_approved` и `human_accepted`. Проверка кода показала, что так их применить нельзя (решение EVK-D6, `design.md`):

- гейт читает `requires` по коммитам, привязанным к change через `agent_provenance`; спецификацию одобряют до кода, и на `specification_to_task_plan` привязанных коммитов нет — вид не закрылся бы никогда;
- из стадии `acceptance` перехода нет (архивация идёт внутри стадии), повесить `requires: human_accepted` некуда;
- `specification_to_task_plan` код не продвигает (`evidence_gate::transition_enforcement`), `requires` там только отвечал бы на вопрос.

## What changes

- Capability `evidence-human-kinds` (REQ-EVK-001…003):
  - одобрение спецификации пишет утверждение `spec.approved` о коммите `approved_proposal_commit_sha` в той же транзакции, что и план исполнения;
  - приёмка человеком пишет утверждение `human.accepted` о принятом коммите в той же транзакции, что и запись приёмки, на обоих путях приёмки;
  - ответ «почему change слит и разрешён» показывает оба утверждения.
- Новых видов `requires` нет. Определение процесса не меняется. Вид для одобрения спецификации заводится тогда, когда стадию спецификации начнёт продвигать код (ADR-V2-004: граница вводится вместе с потребителем).
- Вид и утверждение для `archived` не заводятся (EVK-D5).
- Не входит: живой прогон схемы 2 через три перехода (нужен стенд и Explore, решение пользователя отдельно).

## Impact

- Capability: новая `evidence-human-kinds` (REQ-EVK-001…003). Перечень известных типов утверждений (`KNOWN_PREDICATE_TYPES`, REQ-LCT-001) растёт на два; ответ о выпуске получает две новые строки.
- Код последующей реализации: `crates/metadata/src/evidence.rs` (типы утверждений), `crates/spec/src/store.rs` (`ensure_execution_plan`, ответ о выпуске), `apps/server/src/mvp_acceptance.rs` (оба пути приёмки), тесты `apps/server/src/tests`.
- `ai-product-lifecycle.yaml`, `ProductProcessRequirement` и гейт не меняются.
- Зависимости: в архиве `evidence-producers`, `condition-to-requires`, `release-why-allowed`.
