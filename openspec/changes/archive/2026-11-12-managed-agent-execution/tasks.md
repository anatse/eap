# План — черновик, реализация не начата

Зависит от agent-work-continuity и agent-profiles-and-access. M1-B, M2-B, M3-B,
M4-B и M5-B ратифицированы 2026-09-14.
Реализация не начинается до решений и harness spike. Нагрузка проверяется на
реальном controller artifact, а не вызовом скопированной функции scheduler.

- [x] 1.1 Принять M1–M5 и эксплуатационные границы (Opus → Sonnet; выполнено 2026-09-14: для M1–M5 выбран B; конкретные числовые лимиты задаются профилем/deployment config и проверяются реализацией; тяжёлый loop не размещается в server).
- [x] 1.2 Реальный spike реализаций принятого HarnessAdapter для agent-harness и harness-rs (Opus → Sonnet; выполнено 2026-09-14: закреплены agent-harness 0.6.0-alpha.2 и harness-rs/harness-rs-loop 0.0.65; process/event/cancel и MockModel/AgentLoop проверены без сети; checkpoint остаётся платформенной boundary; upstream cancellation/golden_path tests harness-rs-loop заблокированы отсутствующими dev-dependencies).
- [ ] 2.1 Отдельный controller, deployment flag и dispatch modes (Sonnet; зависит от 1.1; REQ-MAE-001,002,009; ловушка: выключенный controller ломает external workers).
- [ ] 2.2 Profile selection и durable Job intent/reconciliation (Sonnet; зависит от profiles 2.3,2.1; REQ-MAE-003,005; ловушка: restart создаёт второй Job).
- [ ] 2.3 Kubernetes Job с policy-derived isolation/resources (Opus → Sonnet; зависит от 2.2; REQ-MAE-004; ловушка: отсутствие Kata молча включает runc).
- [ ] 2.4 Adapter events, usage, cancel и terminal lifecycle (Sonnet; зависит от 1.2,2.3; REQ-MAE-008; ловушка: adapter становится второй БД task state).
- [x] 2.5 Waiting без Pod и cold recovery новой попыткой (Sonnet; зависит от continuity 2.6,2.4; REQ-MAE-006,007; выполнено 2026-09-23: реальный worker создал immutable checkpoint, перешёл в `waiting_human` и освободил Job; controlled deletion Job после checkpoint зафиксировала исходный run как `lost`, создала fenced continuation с новым grant и epoch 2, без пересоздания старого Job).
- [ ] 2.6 Idle/load/restart contract на двух controller replicas (Sonnet; зависит от 2.5; REQ-MAE-005,009; ловушка: тест не запускает настоящий service loop).
- [ ] 3.1 Dogfood автономной задачи до MR с kill/restart (Sonnet; зависит от 2.6 и profiles 2.4; результат: реальный K8s evidence; ловушка: пользователь вручную переносит контекст).
