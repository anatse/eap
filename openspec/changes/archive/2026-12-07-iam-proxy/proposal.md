# iam-proxy: убрать access token из браузера

## Why

Браузерное приложение сегодня само проводит вход Keycloak и держит токен:

- `web/src/auth.ts:10-16` — комментарий в коде называет хранение токенов в `sessionStorage` не
  production-решением и целевым называет BFF, выносящий токены из браузера;
- `web/src/auth.ts:129` — `sessionStorage.setItem(SESSION_KEYS.accessToken, …)`;
- `web/src/api.ts:875`, `web/src/api.ts:885` — каждый вызов прикрепляет `Authorization: Bearer` из
  этого хранилища;
- `web/src/App.tsx:68-74` — OAuth callback обрабатывает само приложение.

Любой скрипт на странице (XSS, скомпрометированная зависимость) читает токен из `sessionStorage`.
Бэкенд для изменения готов: `apps/server/src/authn.rs:58-80` принимает любой верифицированный Bearer,
`apps/server/src/users.rs:200` отдаёт идентичность вызывающего (`GET /me`).

## What changes

Новая capability `browser-session-bff`, REQ-AUTH-001…004:

- REQ-AUTH-001: браузер не получает токены; OIDC-поток выполняет серверный iam-proxy (oauth2-proxy);
идентичность — только из `GET /me`;
- REQ-AUTH-002: порт браузера слушает только iam-proxy; маршруты браузера удаляют входящий
  `Authorization`; машинные клиенты ходят в бэкенд напрямую;
- REQ-AUTH-003: сессия — cookie `HttpOnly`/`Secure`/`SameSite=Lax`, CSRF встроенный, на каждый запрос;
- REQ-AUTH-004: обновление токена одним обменом на параллельные запросы, конец сессии при отзыве.

Состав: `iam-proxy/` (конфигурация oauth2-proxy), клиент `platform-bff` в
`keycloak/realm-export.json`, фронтенд без токена, `docker-compose.demo.yml`, dogfood
(`scripts/redeploy.sh`, `run-platform.sh`), e2e-тесты `web/e2e/`. Решения и сравнение стеков —
`design.md` (oauth2-proxy выбран по критерию воспроизводимости стенда; OpenResty в окружении
разработки не устанавливается и не проверяется end-to-end).

## Impact

- Capability: новая `browser-session-bff` (REQ-AUTH-001…004). Существующие требования не меняются.
- Код: `web/src/auth.ts`, `web/src/api.ts`, `web/src/App.tsx`, `web/src/config.ts`,
  `web/docker-entrypoint.sh`, `web/Dockerfile`, `web/e2e/`, новый `iam-proxy/`.
- Развёртывание: `docker-compose.demo.yml`, `keycloak/realm-export.json` (новый клиент `platform-bff`,
  `platform-web` удаляется после перевода тестов), `scripts/redeploy.sh`, `run-platform.sh`.
- Бэкенд: без изменений (`crates/auth`, `apps/server`).
- Документация: `docs/ru/manual`, `DEMO.md`, `openspec/project.md`.
- Зависимость от других change'ов: нет.
- Миграция: существующее развёртывание ставит iam-proxy перед бэкендом, открывает порт браузера только
  для него, добавляет клиента `platform-bff`; пока старый режим (`platform-web`, токен в
  `sessionStorage`) остаётся, уязвимость остаётся — миграция заканчивается его удалением.
