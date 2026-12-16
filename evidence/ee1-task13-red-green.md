# EE-1 task 1.3 — zero-test correction (c06907bb): red→green record

Один платформенный acceptance path, два уровня отказа:

1. **Runner (crates/agentgw)** — `run_validation_with_commands` больше не публикует
   success Check Run для acceptance-сценария, чей declared test task не исполнил
   ожидаемые тесты. Новая чистая функция `acceptance_verdict::acceptance_success_refusal`
   (платформенный код, читает platform-collected лог Job): отказ при 0 исполненных
   тестов, отсутствии libtest-сводки, compile/build-ошибке до тестов, started без
   terminal marker (cancelled/timed_out), не стартовавшей задаче, отсутствии
   `... ok` у каждого объявленного в command фильтра (renamed / filtered out /
   ignored / skipped). Причина отказа записывается в Check Run
   (`details.acceptance_refusal`); non-test declared contracts (специализированная
   verification, design.md Р7) не затрагиваются.
2. **Authoritative Merge Gate (apps/server)** — `valid_runner_evidence` теперь
   требует, чтобы trusted execution нёс собранные structured results
   (`verification_manifest`, миграция 0272): integrity binding по sha256,
   completeness, provenance, executed > 0, failed = 0, отсутствие конфликтующих
   исходов одной identity (REQ-UVE-010), наличие каждого объявленного фильтра
   среди passed-результатов. Отсутствие манифеста для test-based сценария —
   отказ. Специализированные non-test контракты сохраняют собственные правила.
   `authenticity=false` (честный in-process residual, design.md Р3) принимается
   в рамках объявленной verification policy и не блокирует стандартные unit-test
   results — требование владельца §2 выполнено: ни автоматического принятия
   недостоверного, ни запрета обычных результатов.

## Red (реальные прогоны)

Дефект на мастере документирован регистрацией c06907bb: семь acceptance Check
Run'ов кандидата c4b0dcec зелёные при «running 0 tests» в логах — историческое
evidence красного поведения (не перезаписывается).

**Найдено авторитетной validation на этом MR (реальный red платформенного
дефекта, закрыт здесь же)**: integrity binding манифеста не переживал jsonb
round-trip — Postgres `jsonb` переупорядочивает ключи объекта (по длине, затем
байтно), поэтому sha256 по серийной форме serde не совпадал с прочитанным.
Следствие: любой сохранённый манифест «не проходил» собственную целостность.
Исправление: `manifest_digest` считает дайджест по jsonb-канонической форме
(ключи по (длина, байты)); регрессионный тест
`the_digest_survives_a_jsonb_key_reorder`. Эффект виден и за пределами MR:
task 1.2's `verify_manifest_binding` теперь работает на прочитанных из БД
манифестах. Второй red той же validation — consolidation fixture без
structured results, которую новый fail-closed гейт честно отказал; fixture
переведена на настоящий evidence-контракт (реальный манифест с passed
identity), и тест зелёный на реальном ephemeral Postgres.

Красные прогоны новых тестов в процессе разработки (реальные выводы cargo test):

1. `verification-results::filters::positionals_are_filters_and_flags_keep_their_values`
   — FAILED на первой реализации парсера фильтров: `cargo test -p spec --test lib X`
   принимал `lib` (значение флага `--test`) за имя теста. Флаги-потребители значений
   расширены; тест зелёный.
2. `agentgw::acceptance_verdict_tests::a_compile_error_before_the_tests_is_refused`
   — FAILED: вердикт был `Unproven` («left no libtest summary») вместо
   compile/build-error причины: `evidence_verdict` при exit 0 не доходит до
   compile-маркеров. Добавлена явная проверка compile-маркеров; тест зелёный.
3. `server::spec_traceability::tests::a_manifest_with_the_expected_identity_passed_is_evidence`
   — FAILED дважды на этапе сборки теста (state `failed` вместо `passed`):
   details check-run'а не нёс command/canonical/fingerprint, вычисленные от
   verification-контракта с command. Помощник `runner_details_for_test_based_contract`
   пишет их так же, как реальный runner. Тест зелёный.

```
failures:
    verification_results::filters::positionals_are_filters_and_flags_keep_their_values
    agentgw::acceptance_verdict_tests::a_compile_error_before_the_tests_is_refused
    server::spec_traceability::tests::a_manifest_with_the_expected_identity_passed_is_evidence
```

## Green

`evidence/ee1-task13-green.log` — реальные прогоны:
- `cargo test -p agentgw acceptance_verdict` (11 тестов) — ok;
- `cargo test -p server spec_traceability` (19 тестов: 12 прежних + 7 новых) — ok;
- `cargo test -p verification-results` (5 + 6) — ok;
- `cargo test -p server --bin server cag_gate_tests` (27, реальные ephemeral Postgres) — ok, включая ранее красный consolidation-тест;
- `cargo clippy -p verification-results -p agentgw --all-targets`, `cargo clippy -p server` — без предупреждений.

Регрессии по списку владельца §3: exit 0 при нуле тестов; suite без ожидаемого
identity; filtered-out; ignored/skipped; failed test (обычный failure-путь);
incomplete manifest; conflicting results (fail-closed, не два success);
invalid provenance (чужой SHA / нет binding); cancelled/timed_out (нет terminal
marker; execution-уровень уже отказывал status='succeeded' фильтром);
специализированная verification без unit tests — свой контракт сохранён
(runner: non-test command; gate: non-cargo-test command / producer marker
`platform_server_verifier`).

## Границы (честно)

- Локальные unit/в-контуре тесты не доказывают авторитетный путь целиком:
  окончательное доказательство — штатная platform validation на MR и зелёный
  authoritative Merge Gate (по решению владельца §3 «локальное evidence_ok=false
  само по себе недостаточно»). Runner-сторона вступает в силу после redeploy
  сервера (перезапуск делает пользователь).
- Первое живое ingestion-доказательство (manifest в verification_manifest) появится
  на первой штатной validation после redeploy — отдельный дорогостоящий прогон
  не запускался по решению владельца.
