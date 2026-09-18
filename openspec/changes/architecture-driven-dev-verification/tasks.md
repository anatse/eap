# План — завершённая реализация и доказательство

Зависит от continuity и profiles/access; managed pool необязателен. V1-B, V2-A,
V3-B и V4-B ратифицированы 2026-09-14.
Первый production-like adapter — реальный Jenkins, reference adapter используется
для fault injection и явно так называется.

- [x] 1.1 Принять V1–V4 и область Dev lease (Opus → Sonnet; выполнено 2026-09-14: V1-B/V2-A/V3-B/V4-B; постоянная config через Git, Jenkins за общим DeploymentAdapter; реализация не начата).
- [x] 2.1 Deployment binding в architecture projection и API/UI (Sonnet; зависит от 1.1; REQ-ADV-001,002; ловушка: URL из задачи обходит binding).
- [x] 2.2 Environment verification lease/queue/fencing (Opus → Sonnet; зависит от 2.1; REQ-ADV-003,008; ловушка: lease покрывает deploy, но не тесты).
- [x] 2.3 DeploymentAdapter contract и fault-injection reference service (Sonnet; зависит от continuity 2.5,2.2; REQ-ADV-004,005, V4-B; ловушка: adapter всегда идемпотентен и не проверяет unknown).
- [x] 2.4 Реальный Jenkins trigger/reconcile/callback с SecretStore (Opus → Sonnet; зависит от profiles 2.4,2.3; REQ-ADV-004,005; ловушка: только callback без сверки после потери события).
- [x] 2.5 Сверка actual versions и deployment-scoped Check Runs (Sonnet; зависит от 2.4; REQ-ADV-002,006,008; ловушка: success привязан только к желаемому SHA).
- [x] 2.6 Ограниченный observability adapter и evidence (Opus → Sonnet; зависит от 2.5; REQ-ADV-007; ловушка: summary сохраняется без исходного запроса и redaction).
- [x] 3.1 Dogfood двух change на общем Dev с kill/drift/forged callback (Sonnet; зависит от 2.6; результат: реальный Jenkins и версии стенда; ловушка: reference adapter назван реальным Dev доказательством).
