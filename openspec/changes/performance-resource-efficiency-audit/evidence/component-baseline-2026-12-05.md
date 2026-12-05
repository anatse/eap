# P0.3a — Free Component Baseline: измерения (2026-12-05)

Все измерения — в изолированной локальной среде (worktree, клон) на EAP commit
`7610c7238`. **Это НЕ измерение managed Kubernetes execution** — локальный
component baseline. Ни одного платного model call не сделано. Production runtime
не менялся.

Environment manifest (сокращённо): OS Linux, rustc 1.100.1 (20ddd0171 2026-11-25),
cargo 1.100.1 (3acc79c0c 2026-11-05), Python 3.15.2; ветка
`p0-1-measurement-readiness`, база `7610c7238`.

## 1. Build cache: cold vs warm (`cargo check -p spec`)

| Состояние | Wall | User | Sys | Max RSS | Условие |
|---|---|---|---|---|---|
| COLD (пустой target) | 47.88 s | 3 m 49 s | 41.6 s | — | первый прогон |
| WARM (target заполнен) | 1.02 s | 0.57 s | 0.22 s | 131.5 MB | повторный прогон |

Исследовательский вопрос: насколько cold build cache доминирует в стоимости
сборочной стадии. Ответ: **cold ~48 с против warm ~1 с (~47× разница)** на одном
крате. Для D2/D3 это значит, что прогрев build cache — доминирующий фактор
сборочной стадии, а не компиляция изменённого кода.

Ограничение: один крат `spec`; workspace cold build дороже; не измерялся.

## 2. Git checkout (`git clone --depth 1 file://…`)

| Операция | Wall | User | Sys | Max RSS | Размер репо |
|---|---|---|---|---|---|
| clone --depth 1 (локальный, 1.3 GB) | 9.78 s | 10.28 s | 2.18 s | 341 MB | 1.3 GB |

Исследовательский вопрос: стоимость Git checkout изолированного репозитория.
Ответ: ~9.8 с wall для поверхностного клона локального 1.3 GB репозитория;
сетевой clone дороже. `--depth 1` заметно дешевле полного (полный не измерялся).

Ограничение: file:// clone (без сети); production GitHub/Gitea clone дороже.

## 3. Test execution (`cargo test -p spec`)

| Операция | Wall | Max RSS | Результат |
|---|---|---|---|
| cargo test -p spec (build ~warm) | 1 m 30.8 s | 753.8 MB | 131 passed, **1 pre-existing failed** |

**Важное найденное (не связано с change):** тест
`crates/spec/tests/task_line.rs::every_real_line_with_a_dependency_clause_yields_dependencies`
**падает на чистом master `7610c7238`** (проверено в отдельной worktree без моих
изменений). Причина — строка из change `propose-onto-existing-branch`
(`tasks.md` строка про `propose_file_change` с `зависит от 0.1 (D1)`): тест не
извлекает зависимость из реальной строки. Это **pre-existing красный тест**, не
дефект данного аудита.

Следствие для D2/D3 acceptance: нельзя требовать «`cargo test -p spec` зелёный»
как критерий — известный красный тест исключается. Приёмка D2/D3 должна
использовать `cargo check` + targeted tests (исключая `task_line`), либо
`cargo test -p <crate> --lib` где применимо.

## 4. Checkpoint publish/restore

`list_checkpoints` / `get_checkpoint` доступны через MCP. Для безопасной
проверки publish/restore нужна тестовая среда с BlobStore; в текущей среде
не запускалось (нет безопасного стенда). Классификация: BLOCKED до тестовой
среды (не production). Не измерялось.

## 5. Cleanup

Изолированный клон `fixture-clone` и master-check worktree удалены. Production
репозитории не затронуты.

## Сводка расхода ресурсов (бесплатная часть)

- платные model calls: 0;
- component runs: 4 (cold check, warm check, clone, cargo test) — в пределах ≤12;
- CPU-hours: ~0.1 ч (build ~4 мин CPU) — в пределах ≤4;
- memory-time: пик ~754 MB на cargo test — в пределах 8 GiB·ч;
- стенд: <1 ч — в пределах 1 дня;
- инженерное время: в пределах 8 ч.
