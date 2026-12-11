Исправить два подтверждённых живым прогоном fail-open пути Merge Gate (fixture MR e246508b, решение владельца 2026-12-11, intent 89ee220f…): (A) потеря change identity при замене MR — identity разрешается по merge_request_id ИЛИ provenance head-коммита, неоднозначность fail-closed; (B) отсутствие snapshot не классифицирует ранее принятый change как genuinely new — детекция принятости по директории change на pinned target-base, принятый без snapshot блокирует merge с именем change, причиной и штатным действием восстановления через create_spec_change_snapshot; genuinely new путь сохраняется; без нормативной дельты — ссылки REQ-CAG-002/006/007; 10 обязательных регрессионных кейсов с независимым red→green по каждому дефекту.

## Трассировка
session: 1c558cc4-4c63-41a3-b3a6-b2ea535e9f83
intent_version: 97171a71a28c0cdac2eb6c043529aad6ae32353877a4db06fbbde183e6178125
spec_version: 981c2c3b34ec2f78f3178f943a8d37d540c2fcd0741be9f3e0840bbd62b99c93
authored: agent-authored
agent_run: ce79a88a-a15f-4573-93d8-449e2715ed57
