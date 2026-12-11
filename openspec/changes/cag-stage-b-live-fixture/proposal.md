# Live fixture Stage B

Seed-обязательство для живого сценария REQ-CAG-010: change объявляет ДВА `acceptance: required` сценария (REQ-CAG-012): первый предназначен для последующего авторизованного снятия через person-only `authorize_required_scenario` (B3), второй сохраняется в amendment-MR и требует доверенного acceptance evidence на точном head SHA этого amendment. Оба verify используют существующий task cag-gate-suite. Реальные SDEL-обязательства не затрагиваются (D5).

Amendment: scenario A lifted by Owner authorization at the Merge Gate; scenario B stays required with exact-SHA acceptance on this MR's head. Change bound to its repository via scope.yaml (seed omission repair, MR 670d89b9).
