# Дизайн — токенная аутентификация registry

## 1. Решено

Пользователь 2026-10-09: адрес получения токена и тип входа **прописываются в конфиге registry** (пример: `login_type: Basic`, `login_url: https://harbor/service/token?service=…&client-id=…&offline_token=true`,
поле ответа с токеном). Причина: Harbor не обязательно подключён к какому-то Keycloak, и службу токенов нельзя угадать. Отклонено (мной, по этому решению): брать адрес службы из `WWW-Authenticate` ответа registry.

## 2. Решения реализации (мои, на ревью пользователя)

- **BA-D1. Поля registry.** В тело `Registry` (`crates/metadata/src/model_catalog.rs`) добавляются `login_type` (`basic` | `anonymous`; регистр не важен при вводе, хранится нижним), `login_url`, `token_field`
  (по умолчанию `token`). Проверка при сохранении: без `login_type` нет и остальных; `login_url` — `http`/`https`-адрес без логина и пароля в адресе и без фрагмента (учётные данные берутся из секрета registry, не из адреса);
  `basic` требует `secret_ref` у registry; `anonymous` его не требует. `http` в `login_url` допустим, только если сам registry по `http` (локальный стенд): служба токенов не может быть менее защищённой, чем registry.
- **BA-D2. Протокол.** Запрос к registry без токена; на `401` с вызовом `Bearer` и при заданном `login_url` платформа делает `GET login_url` (при `basic` — с Basic из секрета; при `anonymous` — без заголовка),
  добавляя `scope=<область>` из вызова registry, если в адресе нет `scope` (если в вызове области нет — платформа называет её сама: `repository:<repository>:pull` для манифеста и тегов, `registry:catalog:*` для списка репозиториев),
  и берёт строку из поля `token_field` ответа JSON. Запрос повторяется с `Authorization: Bearer <токен>`. Одна попытка получить токен на запрос: `401` после токена — «registry не принял токен», без цикла.
  Если `login_url` не задан, а registry требует токен, — отказ «registry … wants a token: set login_url (and login_type) in the settings of the registry». Адрес из `WWW-Authenticate` не используется никогда.
- **BA-D3. Токен не хранится.** Токен действует один вызов платформы к registry; кэша нет. Токен и пароль не попадают в логи и сообщения об ошибках.
- **BA-D4. Ошибки.** Служба токенов ответила `401`/`403` — `Unauthorized` («registry … rejected the credentials at the token service»); недоступна — `Unreachable` с хостом службы; ответ не JSON или без поля `token_field` —
  `Other` с названием поля; registry не принял токен — `Unauthorized`. Прежний отказ «Bearer не поддержан» остаётся только для registry без `login_url`, с новым текстом, что делать.
- **BA-D5. Интерфейс и документация.** Форма registry на странице моделей получает «Тип входа за токеном», «Адрес получения токена», «Поле токена в ответе» (скрыты, пока registry не требует токен — переключатель «Registry выдаёт токен»).
  Руководство 13.1.3 описывает поля и пример для Harbor и Docker Hub.
- **BA-D6. Что не меняется.** Запуск Job'а (kubelet сам проходит токены по Secret'у `dockerconfigjson`); формат секрета `user:password`; Basic-registry работает как раньше (токенный путь включается только на `401` с `Bearer` и только при `login_url`).
