# iam-proxy — дизайн (спецификация изменения)

Статус: одобрен Owner Review 2026-12-06 (стек — oauth2-proxy, границы realm — клиент `platform-bff`).
Нормативная форма требований — дельта `specs/browser-session-bff/spec.md`: REQ-AUTH-001 (браузер без
токена, §1), REQ-AUTH-002 (порт браузера и маршруты, §7), REQ-AUTH-003 (cookie и CSRF, §5), REQ-AUTH-004
(обновление токена, §6). План — `tasks.md`.

## 1. Цель и требование

### REQUIREMENT: Браузер не хранит access token; OIDC и сессия — на стороне сервера
<!-- id: REQ-AUTH-001 -->
Браузерная SPA НЕ ДОЛЖНА получать, хранить или передавать OAuth/OIDC access token. Весь OIDC-поток (Authorization Code + PKCE) и хранение токенов выполняются серверным компонентом iam-proxy (BFF). SPA узнаёт о пользователе только через `GET /me`, возвращаемое бэкендом под проверенным Bearer-токеном, который инжектит сам iam-proxy.

#### Scenario: SPA не хранит токен
- **WHEN** пользователь проходит вход через iam-proxy
- **THEN** в `sessionStorage`/`localStorage` браузера нет ключей `access_token` / `refresh_token` / `id_token`, и SPA не вызывает эквивалент `getAccessToken()`

#### Scenario: Идентификация из бэкенда
- **WHEN** SPA запрашивает `GET /me` через iam-proxy
- **THEN** отвечает бэкенд с проверенным `Claims` (subject, username, display_name, client_id, realm_roles); фронтенд не декодирует токен самостоятельно

#### Scenario: Вход без токена в браузере
- **WHEN** пользователь открывает приложение без сессии
- **THEN** `GET /me` возвращает 401; фронтенд показывает ссылку на `/login` iam-proxy; никакой OIDC-редирект не выполняется браузером напрямую к Keycloak

### Связь с кодом
Технический долг зафиксирован в `web/src/auth.ts`: токены в `sessionStorage` — «not a production hardening pass»; для продакшена нужен BFF, выносящий токены из браузера. iam-proxy реализует этот паттерн.

## 2. Состав компонентов

Состав ниже записан для рекомендованного стека **oauth2-proxy** (§3). При выборе Rust BFF те же обязанности берёт на себя новый crate, при OpenResty — nginx.conf + Lua.

### Новый компонент: `iam-proxy/`
- `iam-proxy/Dockerfile` — образ на базовом образе `oauth2-proxy` с конфигурацией.
- `iam-proxy/oauth2-proxy.cfg` — конфигурация (а не собственный код):
  - `provider=keycloak-oidc`, `client_id`, `client_secret`, `scope=openid`, PKCE;
  - `redirect_url=http://127.0.0.1:5173/oauth2/callback` — стандартный callback-путь oauth2-proxy;
  - `email_domains=*` (авторизация — на стороне бэкенда, не прокси);
  - `--oidc-extra-audience=platform-api` (см. пункт про Keycloak realm ниже);
  - `cookie_secure`, `cookie_httponly`, `cookie_samesite=lax`;
  - `code_challenge_method=S256`;
  - `cookie_csrf_per_request=true` — **обязательно**: по умолчанию `false`, и тогда параллельные state-changing запросы SPA дают ложные срабатывания CSRF;
  - `upstream=http://127.0.0.1:<порт web>` — SPA;
  - `skip_auth_preflight=true` и статические пути `/assets/*`, `/config.json` без аутентификации.
- Отдельный процесс перед oauth2-proxy (nginx) **не требуется**: раздачу статики SPA выполняет сервис `web`, куда oauth2-proxy проксирует upstream.
- Отдельный listener для машинных клиентов — см. §7.

Маршруты браузера (все через сессию oauth2-proxy):
  - `/` → SPA (upstream `web`: статика `web/dist`, либо Vite dev в dogfood-режиме);
  - `/oauth2/start?rd=/` → старт OIDC Authorization Code + PKCE (редирект на Keycloak);
  - `/oauth2/callback` → Keycloak возвращается сюда (суффикс `/oauth2/callback` — конвенция oauth2-proxy); обмен кода на токены; сессия в зашифрованном куки; редирект в приложение;
  - `/oauth2/sign_out` — очистка сессии и end-session Keycloak (`backendLogoutURL`, измерено);
  - `/api/*` → прокси на бэкенд `:8080` с инъекцией `Authorization: Bearer <сессионный access_token>`;
  - `/me` → прокси на `GET /me` бэкенда (идентификация от бэкенда).

Сессия (управляется oauth2-proxy, без собственного кода): зашифрованное куки с `access_token`, `refresh_token`, `expires_at`, `id_token`.

### Изменения во фронтенде (`web/`)
- Убрать клиентскую работу с токеном: `login`/`handleCallback`/`getAccessToken`/`isAuthenticated`/PKCE-хранилище из `auth.ts`.
- `api.ts`: `apiFetch`/`apiMutate` не прикрепляют `Authorization`; звонят на same-origin `/api/*` (Bearer инжектит proxy).
- `App.tsx`: гейт аутентификации через `GET /me` (401 → ссылка на `/login`); нет OAuth-колбэка в SPA.
- `config.ts`: убрать `keycloakIssuer`/`keycloakClientId`/`redirectUri`; оставить `apiBaseUrl` (same-origin / через proxy) и `sshCloneHost`.

### TLS и доверенный сертификат (localhost)

`cookie_secure=true` требует HTTPS с сертификатом, которому доверяет браузер, иначе вход ломается на
редиректах и `Secure`-cookie. Let's Encrypt для `localhost` невозможен (нет публичной валидации);
самоподписанный сертификат требует ручного доверия каждым браузером. Решение — **mkcert**: локальный
CA ставится в системное хранилище один раз, сертификаты для `127.0.0.1`/`localhost` браузер принимает
без предупреждений. Это же закрывает `web/.dev-tls` Vite dev-сервера (та же самоподписанная история).
TLS терминирует веб-слой перед oauth2-proxy (см. развилку маршрутизации ниже); production — свой
реальный CA, mkcert только для стенда.

### Развилка маршрутизации `/` vs `/api/*` — решена 2026-12-06 (Owner Review): nginx + `auth_request`

`oauth2-proxy` проксирует на upstream без перезаписи путей: `uri` с путём **добавляет** префикс, а не
срезает его — измерено на стенде: `/api/repos` доходит до бэкенда как `/api/repos` (404, маршруты
бэкенда — `/repos`). Выбран вариант **nginx + `auth_request`**; `Router::nest("/api")` в бэкенде
отвергнут: он ломает (а) границу «бэкенд без изменений» (proposal Impact, design §8) и (б)
REQ-AUTH-002 scenario «Машинный клиент работает как раньше» — машинные клиенты ходят на `:8080`
напрямую по путям без префикса, и `nest` сделал бы их 404 (дублировать или переписывать маршруты —
тот же лишний слой, ради которого не нужен второй процесс: nginx уже в образе `web`).

Итоговая форма: веб-слой (nginx образа `web`) терминирует TLS (mkcert), `/api/` →
`auth_request /oauth2/auth; auth_request_set $token $upstream_http_x_auth_request_access_token;
proxy_set_header Authorization "Bearer $token"; proxy_pass http://127.0.0.1:8080/;` — срезание
префикса нативное, завершающим слэшем `proxy_pass`, без `rewrite`; oauth2-proxy — auth-only на
`127.0.0.1:4180`, наружу не выставлен. HMR WebSocket идёт через nginx (`Upgrade` проксируется в Vite).
Контракт `X-Auth-Request-Access-Token` — документированное поведение `auth_request` в oauth2-proxy,
проверяется прогоном в задаче 2.1.

### Выход из сессии — Keycloak end-session

`/oauth2/sign_out` oauth2-proxy очищает только свою куку: измерено — Keycloak SSO остаётся жив и
молча перелогинивает. Настроено `backendLogoutURL` с `{id_token}` на end-session Keycloak: после
`sign_out` SSO-сессия убита, повторный вход требует форму логина — измерено на стенде.

### Развилка состава сервиса (задача 3.2) — снята

oauth2-proxy — отдельный сервис (auth-only, `127.0.0.1:4180`), не в образе `web`: он не меняет сборку
SPA и не выставляет порт браузера наружу. Слушателем порта браузера становится веб-слой (nginx),
который и есть «iam-proxy» снаружи.
### Keycloak realm (`keycloak/realm-export.json`) — меняется

Утверждение «realm без изменений» из v1 было ошибочным: oauth2-proxy сверяет `aud` токена с `--client-id` или `--oidc-extra-audience` и отвергает токен при несовпадении — без этого поток ломается на callback. Что меняется в `keycloak/realm-export.json`:

1. **Новый конфиденциальный клиент `platform-bff`** (oauth2-proxy — конфиденциальный клиент по RFC 10017, у него есть `client_secret`; публичный `platform-web` с PKCE для этого не подходит). `standardFlowEnabled=true`, `redirectUris=http://127.0.0.1:5173/oauth2/callback`, `defaultClientScopes=["platform-api-audience","basic"]`.
2. **`platform-api-audience` уже даёт `aud=platform-api`** (realm `defaultDefaultClientScopes`) — бэкенд проверяет именно его (`APP_KEYCLOAK_EXPECTED_AUDIENCE`). В конфигурацию oauth2-proxy добавляется `--oidc-extra-audience=platform-api`, потому что `aud` токена не равен `client_id` прокси. По документации oauth2-proxy (`keycloak-oidc`) `aud` должен совпадать с `--client-id` либо с `--oidc-extra-audience`; второй вариант выбран, чтобы не добавлять `platform-bff` в `aud`.
3. **Audience mapper для `platform-bff` не настраивается**: единственный потребитель токена — бэкенд, и `aud` содержит только `platform-api`. Если позже понадобится `aud=platform-bff` (другой потребитель), это отдельное решение — тогда mapper добавляется, а `--oidc-extra-audience` остаётся.
4. **Valid Redirect URIs** клиента: ровно `http://127.0.0.1:5173/oauth2/callback` (стандартный суффикс oauth2-proxy, задаётся через `--redirect-url`).
5. **Клиент `platform-web`** остаётся для e2e-тестов и переходного периода, затем удаляется (§8).

Это изменение конфигурации realm входит в границы изменения и в план миграции (§8).

## 3. Сравнение реализаций прокси (риск #1)

Главный критерий отбора — **тестируемость в текущем окружении**: платформа evidence-driven («не верь агенту, проверь результат»), поэтому компонент, который невозможно прогнать локально, недопустим без отдельного стенда.

| Критерий | OpenResty + lua | oauth2-proxy | Rust BFF (в crates/) |
|---|---|---|---|
| OIDC Authorization Code + PKCE | через lua-resty-openidc (сторонний модуль) | нативно (OIDC, PKCE,refresh) | нужно реализовать поверх `crates/auth` |
| Сессия в зашифрованном куки | lua-resty-session | нативно | нужно реализовать |
| Refresh token | lua + Keycloak token endpoint | нативно | нужно реализовать |
| Отделение машинного трафика | lua-правило | свой listener/инстанс | свой listener |
| **Тестируемость здесь и сейчас** | ❌ openresty не устанавливается; e2e невозможен | ⚠️ Go-бинарь, можно поднять локально, но не в текущем стеке тестов | ✅ тот же Rust-стеж, `crates/auth`, unit-тесты |
| Новый runtime в продакшене | да (OpenResty) | да (oauth2-proxy) | нет (уже есть сервер на Rust) |

**Рекомендация:** **oauth2-proxy** — если у EAP нет жёсткого требования «всё на Rust». Он даёт тестируемость, зрелость и минимум кастомного кода: готовый OIDC-провайдер для Keycloak, сессия в куке, refresh, cookie-hardening из коробки, и локальный e2e через `docker-compose-keycloak.yaml` из upstream-репозитория.

**Rust BFF** — если единство стека важнее скорости и есть ресурс на поддержку собственного кода аутентификации (например, крейт `actix-web-oidc-bff`); это всё равно ваша ответственность за обновления и безопасность.

**OpenResty** — только при наличии инфраструктурной причины (nginx уже терминирует TLS и не хотите добавлять процесс) и при условии предоставления воспроизводимого локального стенда; Lua-код и стенд поддерживаются вами.

Выбор фиксируется Owner Review; дальнейшая имплементация ведётся под выбранный стек.

## 4. Серверный вход и сессия

Поток входа (все серверное):
1. Браузер → `GET /oauth2/start?rd=/` iam-proxy.
2. iam-proxy генерирует PKCE code_verifier/state, сохраняет в сессию, редиректит браузер на Keycloak `/auth`.
3. Пользователь логинится в Keycloak; Keycloak редиректит на `/oauth2/callback` iam-proxy с `?code=&state=`.
4. iam-proxy проверяет state, обменивает код на токены у Keycloak (`/token`), сохраняет `access_token`, `refresh_token`, `expires_at`, `id_token` в зашифрованном сессионном куки, редиректит в SPA.
5. Далее браузер ходит same-origin на `/api/*`; iam-proxy инжектит `Authorization: Bearer <access_token>`; бэкенд верифицирует JWT сам.

Измерено на стенде: сессия после входа — **2676 байт** в cookie при лимите 4096 (refresh token внутри,
Keycloak RS256, минимальные claims) — запас ~35%; контроль размера остаётся в доказательстве задачи 1.1
(см. `evidence/1.1-e2e-stand.md`), при росте realm-claims — `--session-store-type=redis` (решение тогда
отдельное). `cookie_refresh=10m` — прокси продлевает токен сам, well inside срока жизни access token;
`cookie_expire=12h` — срок сессии браузера.

## 5. Куки и CSRF (риск #3)

CSRF защищает два разных места, и mechanisms разные (обе измерены на стенде):

- **Поток входа** — встроенный механизм oauth2-proxy: cookie `_iam_proxy_session_…_csrf`,
  `HttpOnly`, `Max-Age=900`, отдельная на запрос (`cookie_csrf_per_request=true` — иначе параллельные
  входы отвергаются). Cookie HttpOnly — SPA её не читает и не пересылает вручную; oauth2-proxy
  сверяет её сам на callback.
- **API-запросы** — `SameSite=Lax` сессионной куки: POST/PUT/PATCH/DELETE с чужого сайта браузер
  куку не приносит. Отдельный CSRF-токен для API не нужен и oauth2-proxy его не предоставляет;
  собственная CSRF-логика поверх прокси MUST NOT добавляться. SPA same-origin — CORS-поверхность
  не открывается.

## 6. Refresh token (риск #2)

- Refresh token хранится в том же зашифрованном сессионном куки, что и access token (HttpOnly).
- iam-proxy refresh access_token через Keycloak `/token` с grant_type=refresh_token, когда remaining TTL access_token < порог (например, 60 с), до истечения refresh_token.
- **Concurrent refresh (single-flight):** при параллельных запросах с истёкшим access token ротация refresh token должна быть single-flight'ed — иначе гонка приводит к `invalid_grant` от Keycloak (известная проблема BFF). Решение фиксируется в дизайне, а не всплывает при имплементации.
- При истечении refresh_token — сессия считается завершённой, браузер редиректится на `/login`.
- Политика отзыва: отключённый/удаленный пользователь в Keycloak — access token живет до своего истечения (стандарт JWT); отзыв refresh_token на уровне Keycloak прекращает выдачу новых access token. Более строгий отзыв (черный список JTI в бэкенде) — отдельное изменение, не входит в этот change.

## 7. Маршрутизация браузера и машинных клиентов (риск #4)

Это единственный пункт, который в v1 создавал новый риск, а не закрывал старый. Согласно RFC 10017 / BCP 212 (BFF), входящий `Authorization` на браузерных маршрутах должен **безусловно удаляться**, а затем инжектиться токен из серверной сессии. BFF не может быть «единственным держателем токена», если пропускает произвольный Bearer от клиента.

Контракт разделён на два набора маршрутов:

### Браузерные маршруты (`/api/*`, `/me`, `/login`, `/callback`, `/logout`)
- Входящий заголовок `Authorization` **strip'ится безусловно** — не валидируется, не пробрасывается, не доверяется.
- Токен инжектится только из зашифрованной серверной сессии (HttpOnly кука).
- Без валидной сессии — 401 или редирект на `/login`.
- CSRF-защита для state-changing запросов (§5).

### Машинные клиенты (MCP, curl с PAT, managed workers, git через HTTP)

**Выбрано: отдельный listener (отдельный порт), а не skip-auth-route на общем порту.** Это соответствует принципу «не смешивать браузерный и машинный трафик» — поверхность атаки меньше, аудит проще, конфигурация `oauth2-proxy` предсказуема (все браузерные маршруты требуют сессии, машинные — нет).

- Выходят **вне браузерного BFF** — отдельный порт (например, `:8080` бэкенда напрямую, либо dedicated порт iam-proxy для машинных клиентов), минуя сессионную логику.
- Браузерный трафик и машинный трафик не пересекаются на одном listener'е — нет риска случайной утечки сессионного куки в машинный трафик или наоборот.
- Bearer-токен валидируется бэкендом непосредственно (`crates/auth` верифицирует JWT, PAT через `Basic`).
- Машинные клиенты идут на `:8080` бэкенда напрямую, как сегодня. Отдельный listener — это и есть порт бэкенда: **новый порт не открывается**, машинный трафик просто не проходит через `:5173`.
- Ключевая деталь конфигурации: порт `:5173` в docker-compose и dogfood открывается **только для сервиса iam-proxy**. Если сервис `web` или бэкенд продолжат слушать `5173` на host-сети, браузер сможет обойти BFF, и всё разделение потеряет смысл. Это проверяется на стенде: `curl` на `:5173` без сессии должен возвращать редирект на `/oauth2/start`, а не SPA.

Это гарантирует, что компрометированный скрипт в том же origin не может подсунуть чужой токен через BFF, и что не-браузерные клиенты не ломаются при введении сессии.

## 8. Продакшн и миграция (риск #6)

- iam-proxy входит в **продакшн-развёртывание**, а не только `docker-compose.demo.yml`. Demo — это формат проверки; продакшн получает тот же компонент.
- Машинные клиенты (MCP, PAT, workers, git по HTTP) продолжают ходить на `:8080` напрямую, без изменений.
- Миграция для существующих развёртываний: (1) добавить в Keycloak клиент `platform-bff` (§2); (2) развернуть iam-proxy (oauth2-proxy auth-only + веб-слой с маршрутизацией, §2) перед существующим бэкендом; (3) открыть `:5173` только для веб-слоя iam-proxy; (4) обновить whitelist redirect-URI в Keycloak под адрес прокси. Бэкенд не меняется (он уже верифицирует любой Bearer).
- Старый режим (токен в `sessionStorage`, прямой вызов `:8080` из браузера) выводится после перевода браузерных клиентов на прокси: клиент `platform-web` удаляется из realm, `web/src/auth.ts` — из кода. Пока оба режима существуют, уязвимость sessionStorage остаётся — поэтому миграция должна закончиться удалением старого режима, а не сосуществованием.
- Старый режим (токен в `sessionStorage`, прямой вызов `:8080`) выводится после перевода браузерных клиентов на прокси.

## 9. Развёртывание — k8s dev-stack (решение Owner Review 2026-12-06)

Вся инфраструктура iam-proxy живёт в **k8s dev-stack** рядом с Keycloak и стартует автоматически:
pod'ы oauth2-proxy (auth-only) и веб-слоя nginx (TLS, маршрутизация) описываются манифестом
`k8s/dev-stack/iam-proxy.yaml`, поднимаются скриптом `scripts/run-iam-proxy-k8s.sh` и включаются в
`scripts/redeploy.sh` как компонент `iam-proxy`. На человеке — только перезапуск сервера (`server`)
и web (Vite). Dogfood и demo используют одну и ту же k8s-форму.

- Веб-слой слушает `:5173` (hostPort/NodePort dev-stack), oauth2-proxy — кластерный сервис `:4180`,
  наружу не выставлен.
- Изоляция issuer'а: браузер и бэкенд видят Keycloak как `127.0.0.1:8081` — оттуда же должен
  резолвить его и oauth2-proxy в pod'е (hostNetwork/hostPort dev-stack), чтобы строка `iss`
  совпала у всех троих; способ закрепляется прогоном в задаче 3.2.
- Dogfood: Vite остаётся процессом пользователя, но на отдельном порту (например, `5174`), веб-слой
  nginx проксирует на него SPA и HMR WebSocket (`proxy_http_version 1.1`, `Upgrade`).

## 10. Приемка (DoD) — для Owner Review

- [ ] В дизайне сравнение OpenResty / oauth2-proxy / Rust BFF с критерием «тестируемость в текущем окружении» и выбран вариант.
- [ ] Явно зафиксирован refresh-token flow: где хранится, ротация, single-flight concurrent refresh, истечение, отзыв.
- [ ] Явно зафиксирована политика куки: HttpOnly/Secure/SameSite + CSRF через встроенный механизм oauth2-proxy.
- [ ] Зафиксировано разделение маршрутов: браузерные `/api/*` strip'ят `Authorization`; машинные клиенты идут на `:8080` напрямую, `:5173` открыт только для iam-proxy.
- [ ] В границы изменения включён Keycloak realm: конфиденциальный клиент `platform-bff`, `--oidc-extra-audience=platform-api`.
- [ ] e2e-стенд воспроизводим локально: compose с oauth2-proxy + Keycloak, прогон входа и `GET /me` без ручных шагов.
- [ ] Добавлено требование REQ-AUTH-001 (браузер не хранит токен; OIDC и сессия на сервере).
- [ ] Определено, что iam-proxy в продакшн-развёртывании, с планом миграции.
- [ ] Только после одобрения этого дизайна — формализация в spec и имплементация.

## 11. Что посмотреть в коде перед имплементацией

- `web/src/App.tsx` — обработка callback и sign-in error; после перехода callback забирает iam-proxy, SPA не обрабатывает `?code=&state=`.
- `web/src/config.ts` — URL API и Keycloak; `base URL` меняется на same-origin через proxy.
- `docker-compose.demo.yml` — проброс портов и сервисов; замена 5173 на iam-proxy требует, чтобы фронтенд был за прокси.
- `openspec/specs/` — пока нет специализированного capability-аутентификации; REQ-AUTH-001 добавляется в рамках этого change.
