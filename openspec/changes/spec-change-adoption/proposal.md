# Adoption: одобрение только для внутреннего диалога, внешний change подтверждается merge MR

## Why

Текущее правило adoption смешивает два разных источника change и требует одобрения «диалога» там, где диалога нет. Подтверждающие факты в коде и схеме:

- `db/changelogs/0128-conversation-version-approval.sql:3` — одобрение человека задумано как неизменяемое evidence одной точной версии беседы (пара `intent_sha`/`spec_sha`); текущая версия сессии — лишь указатель.
- `db/changelogs/0231-conversation-approval-kind.sql:4` — «only 'human' counts»: без `approved_kind` агент, владеющий беседой, мог записать approval сам, и adoption fence принимал его за человека.
- `db/changelogs/0186-product-process-git-discovery-start.sql:9` — `product_process_execution` уже несёт `git_source_sha` и `git_change_slug` и `conversation_session_id`; то есть внешний change с известным source SHA отличим от порождённого внутренним диалогом.
- `crates/spec/src/adoption_binding.rs:34` — adoption берёт строки задачи прямо из `change.tasks` («The rows have no physical line; the position stands in for it»), не сверяя их с фактическим `tasks.md` закреплённой версии.

Проблема: внешний change (пришёл без внутреннего intent/spec диалога) вынужденно трактуется как внутренний, платформа либо заводит synthetic диалог, либо требует approval несуществующей беседы, а source pin и содержимое задач не сверяются с принятой версией. Это либо блокирует корректный внешний change, либо создаёт synthetic approval — обе ветки искажают контроль изменений после merge.

## What changes

1. Adoption разделяет два пути по признаку наличия внутренней intent/spec беседы:
   - **внутренний диалог** — требуется предварительное одобрение человеком точной версии (`approved_kind='human'`, пара `intent_sha`/`spec_sha`);
   - **внешний change** — диалог не создаётся искусственно и его approval не требуется; подтверждением считается актуальный proposal/spec, принятый человеком через review и merge MR.
2. Source pin внешнего change выбирается как коммит, принятый человеком (слитый proposal/spec или `approved_proposal_commit_sha`); синтетический или произвольный pin запрещён, неразрешимый pin — отказ.
3. Adoption внешнего change читает фактический `tasks.md` на закреплённой версии и отказывает при расхождении; контроль изменений после merge не ослабляется.
4. Synthetic approvals не создаются ни на одном пути.

## Not included

Ослабление проверок после merge; автоматическое одобрение постановки; новые правила review/merge MR.

## Impact

- Capability: `agent-native-sdd` (adoption и materialize задач — REQ-AGENT-SDD-001, REQ-AGENT-SDD-027; уточняется без их отмены). Опирается на `evidence-human-kinds` (`REQ-EVK-001` `spec.approved`, `REQ-EVK-002` `human.accepted`) и `task-resource-binding` (`REQ-TRB-002`, `REQ-TRB-003`).
- Код: `crates/spec/src/adoption_binding.rs` (чтение фактического `tasks.md` и привязка задач), gateway/REST `adopt` (выбор source pin), слой беседы/adoption fence (`conversation_version_approval`, `approved_kind`), `product_process_execution` (`git_source_sha`, `conversation_session_id`).
- Документы: `db/changelogs/…` при необходимости колонки/проверки source pin.
- Зависимости от других change'ов: нет.