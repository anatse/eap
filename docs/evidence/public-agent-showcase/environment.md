# Стенд Gate A

Снимок фактического состояния на 2026-12-03. Проверялось запуском, не только наличием конфигурации.

## Платформа

| Параметр | Факт |
|---|---|
| SHA работающего master | `79d010a6af2ca869c815554fa55633eb43bfb78c` |
| Процесс | release `server` перезапущен на этом SHA 2026-12-03 |
| MCP | сервер `/mcp` отвечает; текущая сессия использует `enterprise-git-platform` tools |
| Внешний MCP-путь | 224 run'а `opencode` с agent-токеном за 7 дней; 71 run `codex` с human-токеном |
| Managed path | managed controller работает; 17 managed-run'ов за 7 дней, 2 completed |
| Kubernetes | изолированный кластер стенда, validation Jobs доступны |
| Validation isolation | отдельное пространство имён с default-deny egress |
| Validation image | `rust-validation:1.98.1-cargo-cache`; точный digest фиксируется для showcase-validator в Gate B0 |
| Rust в image | `rustc 1.98.1`, проверено запуском Job |
| Host Rust (для ревью) | `rustc 1.100.1`, edition 2024 поддерживается |

## Модели и профили

Admissions (`catalog_role_admission`):

- `deepseek-v4-flash` — propose admitted, coding admitted;
- `ab-flash-compiled`, `ab-flash-legacy` — coding admitted;
- `qwen38-27b`, `qwen-coder` — coding admitted;
- `deepseek-v4-pro` — coding admitted, propose refused.

Ready-профили (14), ключевые:

- `openai-compatible-coding-propose` — роль propose, image `mwa-make4`;
- `openai-compatible-coding-worker` — coding, image `mwa-warm-server-2`;
- `openai-compatible-explore-worker` — explore;
- `ab-coding-compiled`, `ab-coding-legacy`, `ab-advisor-on/off`.

## Привязка результата к SHA

- `validation_execution.implementation_sha` хранит проверяемый SHA;
- checkout валидации: `git fetch --depth=2 origin <sha>`, затем `rev-parse HEAD == sha`;
- Check Run пишется на `(repo_id, sha, context)`; авто-проверка использует контекст
  `agent/validate`;
- конфигурация авто-проверки читается из tip **target-ветки**, не из ветки кандидата;
- свежие факты: `58daaeb4` succeeded (39 задач) на `629ae752…`; `e7ae20cf` failed на `412e51a…`
  из-за отсутствия регистрации changelog в устаревшей ветке.

## Учёт расхода

- `deployment_token_usage_event`: 9 474 события, 9 419 с input/output tokens, 465 run'ов;
- `agent_run` за 7 дней: 313 run'ов, 11 с `usage_source`, 0 с `reported_cost_micros`;
- денежная стоимость в платформе не заполнена. Для Gate B отчёт может дать токены и число вызовов,
  но не полную стоимость.

## Чего на стенде нет

- готового демо-репозитория для фикстуры и настроенного `agent/validate` required-check;
- pinned публичного validation image с оракулом (локальный image есть, digest для публикации — нет);
- заполненного денежного учёта;
- подтверждённой ёмкости managed-пула для двух параллельных исполнителей на новом репозитории
  (нужны assignment/слоты, проверяется в Gate B).
