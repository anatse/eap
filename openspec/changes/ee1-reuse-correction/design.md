# Решения — коррекция интеграции run_required_acceptance

Нормативной дельты нет; всё ниже — связывание уже принятых решений EE-1 (docs/ee/ee1-design.md) на существующем entry point. Новый архитектурный цикл не открывается.

## D-1: один entry point, один план

`run_required_acceptance` перед любым резервированием вызывает `VerificationPlanner::plan` (crates/metadata) по обязательным test identities сценария (binding task → declared filters, фактическая конфигурация) на exact candidate SHA. Альтернатива «параллельный acceptance-механизм рядом» отклонена — это второй planner (ловушка ee1-design §8).

## D-2: evidence из projection, не из Job

При полном покрытии acceptance evidence формирует acceptance projection (task 3.1, crates/metadata) из trusted results suite (verification_manifest/verification_result, task 1.2): exact SHA, canonical identity, fingerprint, binding, producer. Новый execution record не создаётся; ответ MCP называет source execution и reused identities. Job создаётся только для missing.

## D-3: intent по обязательствам, не по контексту

Durable intent (task 2.3) идентифицируется workload identity = (обязательные test identities, конфигурация исполнения, SHA). check_context в execution record сохраняется для trace, но идемпотентность/дедупликация строится по workload identity — иначе два scenario keys с одинаковыми обязательствами дают два ключа (измеренный дефект 4.1).

## D-4: fail-closed fallback

Отсутствие/невалидность trusted результатов, несовместимая конфигурация, другой SHA, failed/incomplete/ignored/skipped/zero-test — план не даёт reuse: выполняется прежний путь с физическим исполнением недостающего. Тишина planner'а никогда не выглядит как положительное evidence (REQ-UVE-009/010).

## D-5: обратная совместимость ответа

MCP-ответ run_required_acceptance сохраняет нынешние поля (succeeded, outcome, logs, task_id, check_context, implementation_sha, evidence_url) и дополняется планом (reused/active/missing, source_execution_id). REST/UI потребляют тот же авторитетный gate — второй проекции нет.

Источники: message:1, file:crates/metadata/src/verification_planner.rs, file:crates/agentgw/src/tools/change_write.rs