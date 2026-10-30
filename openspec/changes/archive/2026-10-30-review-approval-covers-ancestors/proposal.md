# Одобрение головы MR закрывает `review_approved` и на её предках

## Why

MR из нескольких коммитов, который человек одобрил один раз на финальной голове, навсегда остаётся на enforced переходе `review_to_acceptance`. Повторное одобрение не помогает.

Чем подтверждено:

- Гейт требует, чтобы требование было закрыто на каждом коммите change'а, и ищет строки Evidence только о самом коммите: `crates/spec/src/evidence_gate.rs:62-67` (цикл по коммитам), `:91` (`row.subject_ref == commit`).
- Набор коммитов — все коммиты change'а из `agent_provenance`: `crates/spec/src/store.rs:750-755`. `propose_file_change` пишет `commit_sha` на каждый коммит, в том числе на дописывание в ветку (`update_branch`).
- Решение ревьюера пишет `review.submitted` только о голове MR в момент решения (REQ-EVP-002): `crates/agentgw/src/tools/merge_request.rs:487-497`.
- Probe 2026-10-30 (тест `probe_one_approval_of_the_final_head_leaves_the_earlier_commit_open`, ветка `agent/claude/review-approved-probe`, не слита): одно одобрение финальной головы → `409 Conflict "… waits for unmet requirements: review_approved (no statement on <первый коммит>)"`, переход enforced, повторное одобрение ответ не меняет. Оговорка: второй коммит в probe сделан новой веткой (так устроен harness теста), не `update_branch`. То, что `update_branch` тоже пишет `commit_sha` в `agent_provenance`, установлено чтением `crates/agentgw/src/gateway/events.rs`, прогоном не проверено.

Решение пользователя 2026-10-30, вариант 1 (record_decision `635d5ea0`): для `review_approved` коммит change'а закрыт, если человек одобрил голову MR, предком которой (или ею самой) коммит является, и действующие решения ревьюеров о такой голове не просят изменений. Коммит, добавленный после одобренной головы, открыт до нового одобрения. Набор коммитов для других видов не меняется.

## What Changes

- **MODIFIED REQ-EVP-003** (capability `evidence-producers`): правило закрытия `review_approved` на коммите учитывает одобрение головы, которая этот коммит содержит. Новые сценарии: одно одобрение финальной головы закрывает и предков; коммит после одобрения открыт; запрос изменений на голове снимает закрытие её предков.
- Гейт `evidence_gate` остаётся чистой функцией и получает покрытие «коммит → коммиты change'а, которые его содержат». Покрытие считает store через git (EVR-D2).
- Правила для `check_passed`, `validation_passed`, `dev_verified` и набор связанных коммитов не меняются. REQ-EVP-002 не меняется: утверждение по-прежнему пишется только о голове.

## Impact

- Capability: `evidence-producers` (REQ-EVP-003). REQ-EVP-001, -002, -004 не меняются.
- Код: `crates/spec/src/evidence_gate.rs` (правило `review_approved`), `crates/spec/src/store.rs` (покрытие для гейта и ответа «почему»), новая граница «предок коммита» в `crates/spec`, её реализация над `GitBackend::merge_base` в `apps/server` (место сборки `SpecStore`).
- Тесты: probe становится red-тестом реализации (assert обращён).
- Зависимостей от других change'ов нет. С `evidence-human-kinds` не пересекается: тот change не трогает `review_approved`.
