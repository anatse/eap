# EE-1 task 2.2: gate-level acceptance case

Этот change несёт обязательные SDEL-сценарии (`specification-driven-execution-lifecycle`):
12 сценариев с обязательными verification-декларациями (контексты `ci/sdel-*`).
Кейс 2.2: обязательства поданы агентом через реальный MR, проверены authoritative
Merge Gate и сняты из trusted результатов suite при нуле дополнительных acceptance
Jobs. Подробности измерения — `docs/ee/ee1-acceptance-after-1.4.md`.
