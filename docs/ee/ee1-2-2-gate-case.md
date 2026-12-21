# EE-1 task 2.2: gate-level acceptance case

Этот change несёт обязательные SDEL-сценарии (`specification-driven-execution-lifecycle`):
12 сценариев с обязательными verification-декларациями (контексты `ci/sdel-*`).
Кейс 2.2: обязательства поданы агентом через реальный MR, проверены authoritative
Merge Gate и сняты из trusted результатов suite при нуле дополнительных acceptance
Jobs. Подробности измерения — `docs/ee/ee1-acceptance-after-1.4.md`.


Повтор кейса на master b7fd820b: обязательства унаследованы из дерева (change specification-driven-execution-lifecycle).

Приёмка 2.2: suite 17849b5d → completeness=true → 12 acceptance-запросов при нуле новых executions → blockers gate сняты. Отчёт будет добавлен в docs/ee/ee1-acceptance-after-1.4.md.
