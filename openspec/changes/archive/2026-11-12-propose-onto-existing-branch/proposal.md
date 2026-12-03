# Дописывание в ветку существующего merge request через propose_file_change

## Why

`propose_file_change` всегда создаёт новую ветку и отказывает, если ветка есть: параметр `new_branch` «must not already exist» (`crates/agentgw/src/types/change_write.rs:131`), ref создаётся с `old = 0000…` (`crates/agentgw/src/tools/change_write.rs:522`, вызов `update_ref(ref, zero, commit)`), а рабочее соглашение закрепляет это правилом «propose_file_change — всегда новая ветка, никогда существующая» (`openspec/config.yaml: context`, шаг 7). Других записывающих инструментов у агента нет: `commit_workspace_changes` дописывает только в ветку workspace активного run'а (`mcp__commit_workspace_changes`, CAS по `expected_old_sha`), а workspace по соглашению непригоден для ad-hoc работы.

Цена этого ограничения подтверждена на практике 2026-10-21, в сессии MAR/HTE:

1. Merge Gate потребовал разрешить конфликт слияния в `web/src/pages/OrgModelsPage.tsx` у MR `7802472d` (после слияния Codex 6.5 в ту же строку `canSave`). Дописать разрешение в ветку MR агент не мог. Пришлось открыть два новых MR (`374add8c`, `b4654d3b`) с теми же изменениями, а старые оставить человеку на закрытие.
2. MR стоял в стеке (`stacked_on_mr_id`). Новая ветка — это новый MR, и стек пришлось пересобирать вручную; человек указал на это сам: «если можно просто докоммитить в ветку старого», «тем более там стек».
3. Каждый новый MR теряет обсуждение, ревью и привязку Check Run/acceptance (evidence привязано к SHA и к MR), хотя содержательно это то же изменение.
4. Исправление замечания ревью на открытом MR по тем же причинам невозможно без нового MR.

## What changes

- `propose_file_change` получает режим дописывания: указанная существующая ветка и ожидаемый tip (`expected_old_sha`) вместо «пустой» старой стороны ref. Коммит строится поверх текущего tip этой ветки, ref обновляется compare-and-swap'ом; при расхождении tip запись отклоняется без изменений.
- Границы режима задаёт `design.md`: на какие ветки можно писать, как действует branch protection, нужен ли второй родитель (merge-коммит для разрешения конфликта).
- Агентский след (run, задача, change) обязателен так же, как для создания ветки; провенанс записывает ветку, старый и новый SHA.
- Рабочее соглашение (`openspec/config.yaml: context`, шаг 7; описание инструмента; руководство) говорит о двух режимах, правило «никогда существующая» заменяется правилом «существующая — только с `expected_old_sha`».
- Режим «новая ветка» не меняется: параметры новые, необязательные; прежние клиенты работают как раньше.

Вне объёма: слияние MR агентом (инструмента merge по-прежнему нет), force-push и переписывание истории, запись в default branch и в защищённые ветки.

## Impact

- **Capability:** новая `agent-branch-update` (REQ-PEB-001, REQ-PEB-002, REQ-PEB-003 — merge-коммит с `merge_parent`, решения D6–D11 ждут ратификации); опирается на `agent-native-sdd` REQ-AGENT-SDD-035 (след записи) и `agent-working-agreement`.
- **Код:** `crates/agentgw/src/types/change_write.rs` (параметры), `crates/agentgw/src/tools/change_write.rs` (`propose_file_change_impl`: разбор режима, CAS, branch protection по образцу `delete_branch_impl`), `crates/agentgw/src/golden/tool_surface.json` (схема инструмента), провенанс.
- **Документы:** `openspec/config.yaml` (`context`, шаг 7), `docs/ru/manual/11-mcp-and-agents.md` (описание `propose_file_change`), `openspec/self-ident.md`.
- **Зависимости от других change'ов:** нет. Работа по MR в стеке (`stacked_on_mr_id`) выигрывает, но от него не зависит; поведение верхних MR после дописывания нижнего — открытый вопрос D3 в `design.md`.
