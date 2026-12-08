# Candidate-aware acceptance: Merge Gate проверяет сценарии по снимку MR, а не по принятой проекции

## Почему

Обнаружен штатный bootstrap-deadlock (2026-12-08, change `specification-driven-execution-lifecycle`).
Платформа требует, чтобы обязательный сценарий change имел исполняемую проверку и её прошедший
результат, прежде чем MR смержится. Но источник дельты, по которому Merge Gate считает
обязательные сценарии, — **принятая проекция** `spec_change_delta` (то, что уже в default-ветке), а не
дельта самого MR.

`apps/server/src/spec_traceability.rs::required_scenario_blockers` читает
`spec_change_delta` через `agent_provenance → repository_change → spec_change`. Проекция
обновляется только при push в default-ветку (`apps/server/src/spec_import.rs::import`,
`is_default_branch`), то есть после merge. В результате change, чья принятая дельта объявляет
`acceptance: required` сценарии без `verify:`, невозможно поправить: поправка — это тоже merge, а
merge блокирует гейт, который читает старую, ещё не исправленную дельту. Никакого owner-override
и прямого push в обход гейта в контракте нет.

Это расходится с уже принятым контрактом приёмки: `REQ-ASE-003` требует блокировать приёмку до
`passed` «на точных версиях spec и реализации», а `REQ-AGENT-SDD-015` — что evidence привязан к
ревизии (`head SHA`). Merge Gate должен оценивать **candidate** (точный pinned-снимок source
head-SHA MR) против **явно разрешённого baseline**.

## Что меняется

- Merge Gate читает change-дерево из точного pinned source head-SHA (`parse_changes_tree` через
  `parse_line_changes`) и фиксирует на всё время оценки: id MR, source head-SHA, **target-base-SHA**,
  имя целевой ветки, baseline-SHA, `repo_id`, линию, `slug`. Смена source head-SHA / target-base-SHA /
  целевой ветки обесценивает оценку и approval-evidence.
- Baseline разрешается раздельно: amendment сравнивается со своим последним принятым снимком;
  новый change — с принятой spec-проекцией на pinned target-base-SHA. Для MODIFIED/REMOVED/
  переименованных требований в baseline добавляются принятые обязательные сценарии из
  `openspec/specs` на target-base-SHA — новый slug не обходит принятые обязательства.
  Неоднозначный/неразрешимый amendment — fail-closed.
- Устойчивая идентичность `scenario_id` (provisional `PROV-SCEN-…` / allocated токен) с записью
  allocation `provisional → allocated`: выделение id у неизменённого сценария не превращается в
  remove+add. Отдельный **версионированный** `scenario_fingerprint` (`cag-fp/1:` + SHA-256 по
  детерминированным каноническим полям).
- Классы сравнения явные: added / modified / unchanged / removed / downgraded.
- Evidence принимается **только на точном candidate-SHA** (`implementation_sha == candidate_sha`)
  при совпадении identity/fingerprint/context, доверенной provenance и успешном/актуальном/
  неотозванном результате; cross-SHA reuse не входит в Stage A.
- Удаление/понижение принятого обязательного сценария — только через **содержательное** human
  approval (согласующий видит точный набор removed/downgraded, rationale и привязку к pinned
  candidate-снимку; обычное одобрение MR без этих фактов недостаточно) + provenance (набор,
  причина, candidate-SHA, `canonical_scenario_id`, MR).
- Fail-closed: кривое/нечитаемое candidate-дерево, неоднозначная привязка, неразрешимая
  identity/baseline, смена pinned-координат во время оценки.

## Чего это не делает

- Не вводит owner-override, прямой push в обход гейта и синтетические acceptance-записи.
- Не ослабляет и не обходит `architecture/conformance`, структурный `spec/traceability`,
  `agent/validate`, approvals, linked tasks, branch protection и merge policy.
- Не меняет путь записи проекции: после merge `spec_import` обновляет accepted projection как
  сегодня.
- Не меняет adoption (`REQ-SEC-001`): привязка сценариев к задачам остаётся по принятой дельте.

## Раскатка (Stage A здесь, Stage B внешний)

- **Stage A (этот change)**: механизм и тесты candidate-aware; свои сценарии объявлены **без**
  `acceptance: required`; существующие обязательные проверки сохраняются; отдельный MR проходит
  существующий гейт без исключений; отдельный deploy. Скрытый self-check: candidate-aware путь даёт
  тот же результат, что legacy, на снимках без новых обязательных сценариев. Stage A полностью
  завершаем без материализации задач Stage B.
- **Stage B (внешний follow-on milestone)**: отдельный OpenSpec change, adoption, MR и критерии
  приёмки, после принятия и развёртывания Stage A; вводит обязательные acceptance-сценарии
  capability (`acceptance: required` + `verify:` вместе с тестом), оценивается развёрнутым
  candidate-aware гейтом.

## Затронутые существующие требования и код

- `REQ-ASE-001…003` (capability `acceptance-scenario-execution`) — реализация приёмки становится
  candidate-aware; текст требований не меняется.
- `REQ-AGENT-SDD-015` (capability `agent-native-sdd`) — evidence привязывается к head-SHA ревизии.
- Вводимые `scenario_id`/`scenario_fingerprint` затрагивают парсер и проекцию
  (`crates/spec/src/parser.rs` — поле `id` у `Scenario`; аллокатор id; render/archive), а не только
  `required_scenario_blockers`.
- Новые требования `REQ-CAG-001…008` (capability `candidate-aware-merge-gate`).
