# Agent Autonomy Policy — implementation plan (S4)

Основание: [design.md](design.md), Owner Decision 2026-12-07. Минимальный
продуктовый срез: два режима, Strict по умолчанию, Standard готовит
проверенный Draft MR; обязательные границы и merge/review сохраняются.

## 1. Режим и наследование

- [ ] 1.1 Хранить и разрешать `strict_control`/`standard_engineering_autonomy` по цепочке Deployment → Organization → Repository → Task; Strict по умолчанию; task только ужесточает; агент не меняет режим. (Sonnet; REQ-AAU-001; доказательство: real REST/MCP на disposable PostgreSQL — repo без настройки strict, org/repo override и task restriction дают ожидаемый effective mode, agent-token изменение отклонено; ловушка: новый параллельный inheritance вместо существующего policy source.)

## 2. Standard autonomy в policy evaluation

- [ ] 2.1 В Standard разрешать prepare-действия (edit/test/red→green/auth/deps/lockfile/commit/push/Draft MR) в approved scope без human approval, сохраняя `RiskFacts`, `risk_class` и evaluation; не понижать HIGH. (Sonnet; зависит от 1.1; REQ-AAU-002, REQ-AAU-003; доказательство: настоящий gateway evaluation/propose — auth-файл и Cargo.lock в scope дают allow с сохранёнными facts, вне scope/protected/merge/prod/secrets/perms остаются deny/human; ловушка: режим меняет risk_class или разрешает merge.)
- [ ] 2.2 Применять одну resolved policy в REST, MCP, managed worker и gateway; блокировка называет правило и источник. (Sonnet; зависит от 2.1; REQ-AAU-003, REQ-AAU-004; доказательство: одинаковый сценарий через REST и MCP даёт тот же verdict/reason, worker/gateway не обходят; ловушка: второй resolver в worker.)

## 3. UI и приёмка

- [ ] 3.1 Показать режим, effective policy, источник, разрешённые действия, обязательные ограничения и human gates в существующих настройках репозитория. (Sonnet; зависит от 1.1, 2.2; REQ-AAU-004; доказательство: browser на реальном repo показывает effective policy и причину блокировки; ловушка: отдельный большой admin UI или выдуманный источник.)
- [ ] 3.2 Принять S4 AC-01…15: Strict не регрессирует, auth/Cargo.lock готовятся без gate, HIGH facts сохранены, merge/protected/secrets/prod закрыты, S1/S2/S3 зелёные. (Sonnet; зависит от 3.1; REQ-AAU-001…004; доказательство: focused red→green + integration evidence; ловушка: объявить автономность по unit-тесту без реального propose/evaluation.)
