# Tasks

- 1.1 Исполнять объявленный задачею `image` как образ validation Job'а в пределах операторского allowlist; конфликт объявлений — отказ (Sonnet; зависит от —; REQ-RBT-003; доказательство: unit-тесты `environment_images` — объявление маршрутизирует, вне allowlist и конфликт отвергаются, отсутствие объявления не меняет поведение).
- 1.2 Специализированный образ e2e (`Dockerfile.e2e-validation`): JRE 21, Liquibase + PostgreSQL driver, Keycloak 26 с baked realm `platform`, поверх штатного rust-validation (Sonnet; зависит от —; REQ-RBT-003; доказательство: образ собирается и публикуется в operator registry, pin в allowlist и tasks.yaml совпадают).
- 1.3 Самонесущая команда `scripts/e2e-dev-stack.sh`: Keycloak → Liquibase → candidate server (TLS) → готовность каждого компонента → Playwright; `INFRA_FAILURE` отдельно от тестов (Sonnet; зависит от 1.2; REQ-RBT-003; доказательство: одна фактическая E2E-проверка `web-product-process-phase-result` в Job'е — зелёная на ветке исправления).
