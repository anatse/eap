Обновить D13, REQ-CR-026 и 4.7.1/4.7.3 для managed-mr-ai-review. Версионируемое дерево Stage/Sequence/Parallel/Branch с обязательным supervisor в Stage и чтением старого списка как Sequence. Branch выбирает первый подходящий case или default, прочие Skipped. DSL TaskType/Tag/StageOutcome/FindingCount/All/Any/Not. TaskType берётся из явного change intent и фиксируется в снимке run; отсутствие даёт false. Если возможны несколько одновременно терминальных стадий, обязательна общая завершающая Stage; её supervisor формирует итог. Durable PostgreSQL block tasks с unique (run_id,block_path), рекурсивный drain, отмена по тегу/head/base/generation и дедлайн 10 минут. UI из дерева, dry-run тем же интерпретатором без публикации. Сохранить независимый bounded diff 4.7.2.

## Трассировка
session: a8fd4993-c6d8-4098-b84b-cfe2471d9a9a
intent_version: 88fdba85346c792421ee32746c7f9ca614e4f2d7bf924ab528c31010bb673ba2
spec_version: 3c37af7557d74cb5c3743a24fb2a06cfa79c064474c037df47fc00f6e559ae2d
authored: agent-authored
agent_run: 755336fe-5ead-4194-aa14-aaeb40963702
