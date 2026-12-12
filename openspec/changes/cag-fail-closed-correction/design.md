# Design — CAG focused fail-closed correction

## Корневые причины (подтверждены живым прогоном, decisions ba59926f / 47187f8e)

- **RC-A**: identity-join `required_scenario_blockers` (`spec_traceability.rs:299-304`) — только `ap.merge_request_id = $1`. Замена MR (`92696ce7` → `e246508b`, та же ветка) оставляет provenance коммитов привязанным к прежнему MR → пустой список slug'ов → пустой список блокеров.
- **RC-B**: ветка `snapshot_count == 0` (`spec_traceability.rs:484`) безусловно классифицирует change как genuinely new; для ADDED-дельты accepted change набор touched (MODIFIED/REMOVED) пуст → obligations пуст → сравнение REMOVED невозможно.

## Решения

- **D1 — identity join (Fix A).** Slug-identity = UNION двух leg'ов: provenance по `ap.merge_request_id = $1` и provenance по `ap.commit_sha = <MR head>` (`propose_file_change` всегда пишет provenance записи head-коммита, который он создал — единственная гарантия, которую мы принимаем, и которую доказывают тесты кейсов 4-5). DISTINCT по `(slug, spec_change_id)` — как сегодня. Больше одного `(slug → spec_change_id)` — существующий fail-closed. Исторические строки provenance не изменяются.
- **D2 — provenance для затронутых дельт (уточнение владельца от 2026-12-12).** Gate сравнивает pinned head с закреплённым merge-base. Для каждого зарегистрированного slug с добавленным, изменённым или удалённым путём `openspec/changes/<slug>/specs/**` нужен provenance, разрешённый по D1. Перенос пути затрагивает и исходный slug. Нечитаемая разница блокирует слияние. Унаследованные без изменений дельты не требуют новой привязки. Проверка всего дерева head отклонена: она блокировала MR с правкой только веб-интерфейса из-за 46 унаследованных change'ей. Неизвестные slug и привязки по D1 обрабатываются по прежним правилам.
- **D3 — классификация (Fix B).** При `snapshot_count == 0`: если директория change существует на pinned `target_base_sha` — change ранее принят. Принятость детектируется ТОЛЬКО деревом зафиксированного merge-base (не mutable tip: target_base зафиксирован до любых чтений, design D1 существующего кода). Принятый без snapshot → merge блокируется: `change <slug> is already accepted (its change dir exists at the pinned target base) but has no accepted snapshot in this repository (fail-closed, REQ-CAG-002/007); recover the baseline via create_spec_change_snapshot against the accepted seed merge before merging`. Target-base content НЕ используется как fallback-baseline.
- **D4 — genuinely new сохраняется.** Нет snapshot И нет директории на target-base → прежний путь (accepted projection на target-base для MODIFIED/REMOVED). Существующие тесты пути остаются зелёными.
- **D5 — snapshot lifecycle не меняется.** `create_spec_change_snapshot` / preview / import не затрагиваются.
- **D6 — тесты.** 10 кейсов владельца; red → green отдельно по A и по B (каждый дефект изолируется конфигурацией фикстуры, чтобы один фикс не маскировал другой); кейсы 7-9 — полная живая последовательность fixture в одном интеграционном тесте на реальном server+DB+git (§4b, стиль `cag_gate_tests`).

## Явно не входит

MCP mirror, backlog UX-дефекты, SDEL, архивация Stage B, повторный дизайн CAG, ручные изменения БД, переписывание provenance.