# Проверка постановки — 2026-10-04

- Baseline master платформы: `bdef6882f6cf7637d35bdac8d0354aa14f593fa7`.
- Задача авторства: `9cf9d912-77fe-4e08-992f-f128d8d2b8f4`.
- Agent Run: `077f8e5b-3ded-4dcb-a998-1e61e7efaa61`.
- IDs REQ-PLW-001…008 зарезервированы через MCP `allocate_requirement_ids`.
- Проверен реальный `crates/spec` этого baseline: `check_proposal`,
  `check_sources`, `parse_delta_file`, `parse_tasks`; утилита читала написанные
  файлы постановки из worktree. Валидатор не переписан и не подменён копией.
- Результат: `[]`, `Requirements: 8; tasks: 10`, exit 0.
- `git diff --check`: exit 0. Контракт scope содержит ID данного репозитория.
- Первый запуск сборки проверки завершился exit 101: `ccache: error: Read-only
  file system`. После переноса CCACHE_DIR и TMPDIR в evidence данного worktree
  повторная offline сборка и проверка завершились exit 0 без предупреждений.
  Это ошибка среды проверки, не focused red тест поведения продукта.
- Реализация, поведенческие тесты, браузерный и сквозной прогон не выполнялись:
  этот инкремент только постановка. Их red/green и живое evidence требуются
  задачами V1; V1 не объявлена готовой.

## Воспроизведение локальной проверки

Утилита и полные логи сохранены в отдельном worktree:
`.worktrees/ai-product-lifecycle-workbench/evidence/proposal-check/`,
`evidence/proposal-validation-initial.log`, `evidence/proposal-validation.log`.
Вызов из корня этого worktree:

```sh
env TMPDIR="$PWD/evidence/tmp" CCACHE_DIR="$PWD/evidence/ccache" CARGO_BUILD_JOBS=4 cargo run --offline --manifest-path evidence/proposal-check/Cargo.toml --target-dir evidence/validation-target
```

Хеш SHA-256 успешного лога: `fbdff6d75ad54e97b4659500db5d49614a9b60f2cc9d0865ab9c67c280f9c39e`.
Команда читает реальные intent/proposal/design/tasks/delta, использует список
восьми зарезервированных IDs и ledger двух прочитанных файлов-источников.
