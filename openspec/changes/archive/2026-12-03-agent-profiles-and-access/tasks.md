# План — реализация завершена (2026-12-03)

P1-B, P2-A, P3-B и P4-B ратифицированы 2026-09-14. Managed execution зависит от этого change. Все проверки используют
реальные policy/SecretStore; plaintext и обход транспорта проверяются отрицательно.

- [x] 1.1 Принять P1–P4 (Opus → Sonnet; выполнено 2026-09-14: P1-B/P2-A/P3-B/P4-B, решения и отклонённые варианты записаны; реализация не начата).
- [x] 2.1 Версионируемый профиль и назначения org/repo через API/UI (Sonnet; зависит от 1.1; REQ-APA-001,002,008; ловушка: переименование переписывает аудит).
- [x] 2.2 Возможности, readiness и объяснимый подбор (Sonnet; зависит от 2.1; REQ-APA-003,004,007; ловушка: skill-tag становится разрешением).
- [x] 2.3 Формирование run grant как пересечения политик (Opus → Sonnet; зависит от 2.2; REQ-APA-005; ловушка: MCP и REST используют разные allowlist).
- [x] 2.4 Ссылки SecretStore, выдача и отзыв credentials (Opus → Sonnet; зависит от 2.3; REQ-APA-006; ловушка: секрет попадает в checkpoint или лог ошибки).
- [x] 2.5 Неизменяемый аудит отзыва и безопасная очистка Agent Run grants (Sonnet; независимая вертикаль после 1.1; REQ-APA-008,009; доказательство: PostgreSQL-тест подтверждает атомарный archive+delete, повторный запуск очистки безопасен, ошибка архива оставляет credential-строку; ловушка: FK/SNAPSHOT ломают удаление либо provenance best-effort принимают за гарантированный аудит).
- [x] 2.6 Серверная фильтрация, поиск и курсорная пагинация PAT (Sonnet; независимая вертикаль после 1.1; REQ-APA-009; доказательство: API с большим числом строк возвращает только выбранный источник и bounded page, курсор не теряет и не дублирует строки; ловушка: фильтрация остаётся клиентской или cursor строится по нестабильному полю).
- [x] 2.7 Вкладки credentials и настройка retention (Sonnet; зависит от 2.5 и 2.6; REQ-APA-009; доказательство: UI каждой вкладки запрашивает только свой источник, поиск/следующая страница работают, смена retention сохраняется после перезагрузки; ловушка: вкладка Agent Run вновь делает общий GET /pats).
- [x] 3.1 Сквозная фоновая задача двумя профилями, разделением grants и отзывом (Sonnet; зависит от 2.4–2.7; результат: реальная атрибуция, отрицательные прогоны, документация; ловушка: один PAT маскирует разные identity или очистка уничтожает аудит).

## Сверка 2026-12-03

- 2.1: версии профиля, назначения org/repo и allow/deny видны в API/UI; `assignments_are_scoped_to_the_organization_and_the_controller_dispatch_honours_them` (`models_deployments_tests`) и `managed_profiles_require_controller_proof_and_keep_identity_across_runs` (`agent_runs_tests`); переименование не переписывает атрибуцию — run пинит `profile_id`/`profile_version`.
- 2.2: capabilities, readiness и причины отказа — в feed/dispatch; skill-tag остаётся hint (`allowed_tools`/`capabilities` проверяются отдельно).
- 2.3: run grant — пересечение профиля, task scope и policy; REST и MCP идут через одно решение (`Unify managed agent run grant scoping`, `scope model admission to active run grant`).
- 2.4: закрыто существующей границей `model-provider-admin`/gateway: профиль не хранит секретов, `credential_ref`/`secret_ref` живёт на deployment/provider, ключ выдаётся только живому run'у по grant; подробности и тесты — `evidence/2.4-credentials.md`.
- 2.5: `agent_run_grant_audit` + миграция `0136`; отзыв пишет `revoke_agent_run_grant`, снимок не содержит token hash/секрета, очистка идёт по `revoked_at`.
- 2.6: PAT фильтруются источником на сервере, keyset-пагинация не теряет и не дублирует строки.
- 2.7: вкладки credentials запрашивают свой источник, retention сохраняется после перезагрузки.
- 3.1: две профиля одного субъекта, разные grants, отзыв и сохраняемый аудит — живые строки и id в `evidence/3.1-two-profiles.md`.
