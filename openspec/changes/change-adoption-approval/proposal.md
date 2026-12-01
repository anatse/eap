## Why

В apps/server/src/spec_api.rs:1760-1816 REST adoption ищет provenance proposal_created по ветке agent/proposal/{session_id}/{slug}. Если запись найдена, проверяются merge MR, текущая approval пары intent/spec и равенство branch tip одобренному commit. При отсутствии такой записи проверка этого источника пропускается, но единый выбор authoritative pin для внешнего merge MR явно не закреплён контрактом.

Тот же внутренний provenance fence повторён в crates/agentgw/src/tools/spec_change.rs:462-500, поэтому REST и MCP имеют одинаковую привязку к диалогу. Между тем crates/metadata/src/conversation.rs:243-251 разрешает request_proposal для intent-сессии без предварительного approval и создаёт задачу proposal. В результате требуемое пользователем различие между внутренним диалогом и внешним proposal не выражено единым правилом, а adoption может останавливаться на несоответствии approval и merge-содержимого.

Источники: message:1; file:apps/server/src/spec_api.rs:1760-1816; file:crates/agentgw/src/tools/spec_change.rs:462-500; file:crates/metadata/src/conversation.rs:243-251; requirement:REQ-AGENT-SDD-011.

## What changes

1. Для proposal, созданного из внутреннего intent/spec диалога, перед созданием или dispatch proposal-задачи требуется человеческое approval точной текущей пары intent/spec SHA. Approval иной версии не подходит.
2. Для change без внутреннего диалога платформа не создаёт conversation session и не требует conversation approval. Человеческим подтверждением служит review и merge MR.
3. Adoption внешнего change выбирает authoritative source из последнего подходящего merged MR и читает tasks.md с его merge commit. Сохранённый source snapshot сравнивается с байтами на этом commit. Изменения вне принятого merge snapshot остаются blocker; новая принятая версия требует нового merged MR.
4. REST и MCP adoption используют одно правило классификации источника и один результат выбора pin. Synthetic approvals не создаются; существующие task rows и статусы при повторной adoption сохраняются.

## Impact

Новая capability change-adoption-approval (REQ-CAA-001…002). Изменения затрагивают apps/server/src/spec_api.rs, crates/agentgw/src/tools/spec_change.rs, crates/metadata/src/conversation.rs и conversation/proposal tests. Change уточняет agent-native-sdd и external proposal adoption.