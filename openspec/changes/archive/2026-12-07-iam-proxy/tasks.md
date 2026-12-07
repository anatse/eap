# План — iam-proxy: убрать access token из браузера

Опирается на готовую проверку JWT бэкендом (`crates/auth`, `apps/server/src/authn.rs`) и `GET /me`
(`apps/server/src/users.rs`). Сначала стенд: каждый пункт доказывается прогоном oauth2-proxy с
настоящим Keycloak, а не чтением конфигурации. Решения — в `design.md`.

## 1. Стенд и Keycloak

- [x] 1.1 Локальный e2e-стенд: oauth2-proxy (podman, host-сеть) против живых Keycloak и бэкенда, команда
  запуска без ручных шагов (Sonnet; REQ-AUTH-001; доказательство: прогон — вход браузерной сессией,
  `GET /me` возвращает `subject` без токена в ответе, размер сессионной cookie измерен (2676 Б < 4096);
  красный при снятии с клиента scope `platform-api-audience`: прокси зелёный (302), бэкенд 401 —
  измерено, ID token всегда проходит `aud=client_id`, поэтому extra-audience красным не рвётся;
  ловушка: вход выполнен curl'ом с токеном напрямую, а не через сессию прокси).
  Стенд поднят и доказан (`evidence/1.1-e2e-stand.md`): `sh iam-proxy/e2e-stand.sh`; alpha-конфиг
  инжектит access token в `Authorization` (`pass_authorization_header` передаёт ID token — бэкенд
  отвергает, измерено 401); `backendLogoutURL` убивает Keycloak SSO после sign_out (без него SSO
  молча перелогинивает — измерено); multi-upstream oauth2-proxy не срезает префикс `/api` —
  маршрутизацию берёт веб-слой nginx (развилка в design.md §2, рекомендация — nginx+auth_request).
- [x] 1.2 Клиент `platform-bff` в `keycloak/realm-export.json`: конфиденциальный, PKCE S256, Valid
  Redirect URI ровно `http://127.0.0.1:5173/oauth2/callback`, scope `platform-api-audience`
  (Sonnet; зависит от 1.1; REQ-AUTH-001; доказательство: импорт realm на стенде и вход; ловушка: импорт
  `--import-realm` не обновляет уже существующий realm — изменение проверено на свежих данных).

## 2. Прокси

- [x] 2.1 Конфигурация iam-proxy (`iam-proxy/`): финализация против `oauth2-proxy` v7.9.0 — TLS
  веб-слоя по mkcert (`cookie_secure=true`, сертификат `127.0.0.1`/`localhost`, CA в системном
  хранилище; mkcert, не Let's Encrypt — для localhost он невозможен), `backendLogoutURL`,
  `cookie_csrf_per_request=true`, `cookie_samesite=lax`, `code_challenge_method=S256`; маршрутизация
  `/api/*` срезает префикс — веб-слой nginx+`auth_request` (решение развилки design.md §2)
  (Sonnet; зависит от 1.2 и развилки маршрутизации; REQ-AUTH-002, REQ-AUTH-003; доказательство:
  `curl` с чужим `Authorization` и сессией A доходит до бэкенда как A; HTTPS без предупреждения
  браузера; sign_out завершает Keycloak SSO; красные при снятии каждого флага; ловушка:
  `cookie_secure=true` с недоверенным самоподписанным сертификатом — вход молча ломается на редиректах).
- [x] 2.2 Обновление токена: один обмен refresh token на параллельные запросы, конец сессии при
  отозванном refresh token (Sonnet; зависит от 2.1; REQ-AUTH-004; доказательство: на стенде короткий
  срок access token, параллельные запросы после истечения, один обмен в журнале; выход из сессии
  Keycloak — следующий запрос ведёт на вход; ловушка: проверка сделана на свежем токене, обновление
  не сработало ни разу).

## 3. Приложение

- [x] 3.1 Фронтенд без токена: убрать PKCE и хранилище из `web/src/auth.ts`, заголовок
  `Authorization` из `web/src/api.ts`, callback из `web/src/App.tsx`, параметры Keycloak из
  `web/src/config.ts`, `web/docker-entrypoint.sh`, `web/Dockerfile`; вход — ссылка на iam-proxy
  (Sonnet; зависит от 2.1; REQ-AUTH-001; доказательство: Playwright на стенде — после входа в
  `sessionStorage`/`localStorage` нет токенов, список репозиториев загружен; красный при возврате
  заголовка в `apiFetch`; ловушка: `getAccessToken()` остался в непросмотренном вызове и шлёт `null`).
- [x] 3.2 Демо-стенд в k8s: манифест `k8s/dev-stack/iam-proxy.yaml` (oauth2-proxy auth-only + веб-слой
  nginx на `:5173`) и `scripts/run-iam-proxy-k8s.sh`; компонент `iam-proxy` в `scripts/redeploy.sh`
  (стартует автоматически; на человеке — только `server` и `web`). Сертификат mkcert для `:5173`
  генерируется скриптом при отсутствии. Изоляция issuer'а Keycloak между pod'ом и браузером
  закрепляется прогоном (Sonnet; зависит от 2.1, 3.1; REQ-AUTH-002; доказательство: `redeploy.sh up
  iam-proxy` затем `curl https://127.0.0.1:5173/` без сессии — перенаправление на вход; вход через
  браузер; ловушка: pod видит `127.0.0.1:8081` как себя, строка `iss` не сходится с браузером и
  бэкендом — каждый вход падает на callback).
- [x] 3.3 Dogfood: Vite остаётся процессом пользователя (порт, например, `5174`), веб-слой nginx в k8s
  проксирует SPA и HMR WebSocket (`proxy_http_version 1.1`, `Upgrade`), `/api/*` → бэкенд; redeploy
  поднимает iam-proxy автоматически (Sonnet; зависит от 3.2; REQ-AUTH-002; доказательство:
  `scripts/redeploy.sh up`, вход в `https://127.0.0.1:5173`, правка файла видна на странице; ловушка:
  прокси поднялся, но HMR молча не работает и правки не видны).
- [x] 3.3 Dogfood: iam-proxy на `5173`, Vite dev за ним (включая WebSocket HMR), обновить
  `scripts/redeploy.sh` и `run-platform.sh`, чтобы `redeploy up` поднимал прокси вместе с сервером
  (Opus → Sonnet; зависит от 3.2; REQ-AUTH-002; доказательство: `scripts/redeploy.sh up` затем вход в
  `https://127.0.0.1:5173`, страница обновляется по правке файла; ловушка: прокси поднялся, но HMR
  молча не работает и правки не видны).
- [x] 3.4 E2E-тесты `web/e2e/`: вход через iam-proxy вместо прямого Keycloak; клиент `platform-web`
  удалён из realm (Sonnet; зависит от 3.1, 3.3; REQ-AUTH-001; доказательство: `npx playwright test`
  зелёный на стенде, в realm нет `platform-web`; ловушка: тесты зелёные, потому что ходят в бэкенд
  мимо прокси с токеном, полученным напрямую).

## 4. Документация

- [x] 4.1 Руководство и `openspec/project.md`: вход через iam-proxy, два порта, переменные, миграция
  существующего развёртывания (Sonnet; зависит от 3.2, 3.3; доказательство: имена сервисов, портов и
  переменных совпадают с `docker-compose.demo.yml` и `iam-proxy/`).
