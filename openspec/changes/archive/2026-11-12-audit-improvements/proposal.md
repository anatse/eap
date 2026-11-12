> **Отозван 2026-11-12** (proof-driven-delivery, инвентаризация, задача 2.4). Change не построен и не ведёт к цели метрики; дельта в `openspec/specs/` не слита, задач на платформе нет. Основание: `openspec/changes/proof-driven-delivery/inventory.md`, раздел «Отозвать».

# Audit & Improvements — архитектурная целостность

## Why

Аудит 26.09.2026 выполнен по запросу пользователя на baseline `e0b7251bc06fd113cd684dad7441c7826c0ba8d5`. Код сопоставлен со структурированной архитектурой, принятыми capability и заявленно выполненными изменениями. Обнаружены разрывы ACL (`apps/server/src/verification_lease.rs:115`), gate/merge snapshot (`apps/server/src/merge_requests.rs:885,1303`) и жизненного цикла Dev (`apps/server/src/dev_verification.rs:187`). Это основания для адресных исправлений, а не переписывания платформы.

## What changes

- Новая capability `architecture-integrity`, REQ-AUD-001…012 выделены через MCP.
- Реестр 12 находок с доказательствами, границами уверенности и regression scenarios: [audit.md](audit.md).
- Порядок исправлений: границы доступа → целостность merge/events/Dev → достоверность архитектуры и статусов → операционная зрелость.
- Существующие MVP/Dev/continuity задачи не дублируются: перед реализацией сопоставить durable tasks и привязать исправление к исходному контракту и данному audit ID.

## Impact

Затрагивает server, agentgw, auth, metadata, architecture, test-support, OpenSpec и operational tooling. Не вводит новый сервис, Git-примитив или вторую модель статусов. Зависит от текущих contracts code-review, agent-native-sdd, agent-work-continuity, architecture-driven-dev-verification; task-webhooks используется как ещё не принятая смежная потребность.

Статус: **предложение на рассмотрение**. Аудит завершён в указанном объёме; исправления не реализованы. P0 — приоритет проверки и закрытия security gap, не утверждение о произошедшей атаке. Решения D1–D3 из [design.md](design.md) не считаются ратифицированными самим фактом создания спеки.
