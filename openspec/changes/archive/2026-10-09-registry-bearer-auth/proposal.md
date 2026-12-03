# Платформа работает с registry, который выдаёт токен (GHCR, Docker Hub, Harbor)

## Why

Платформа говорит с registry только по Basic. Registry, которому нужен токен от службы токенов (GHCR, Docker Hub, Harbor), в ответ на запрос присылает `401` с
`WWW-Authenticate: Bearer …`; платформа отвечает на это отказом «authenticates with a token service (Bearer), which the platform does not support yet». Поэтому с такого
registry нельзя проверить образ, найти образ поиском и зарегистрировать его выбором тега. Так выглядят почти все внешние registry, а внешний registry — это прод
(`agent-images-and-run-journal` D3). Платформенная задача `25186e4d-9313-406f-838d-b6dc446e6ee5`.

Сам запуск Job'а от этого не страдает: kubelet умеет токены и берёт те же `user:password` из Secret'а `dockerconfigjson` (`registry-pull-secret`, REQ-ARI-008).
Не работает только то, что делает сама платформа: проверка, поиск, регистрация по тегу, «Проверить».

## What changes

Решение пользователя 2026-10-09: адрес, по которому берётся токен, и способ входа **задаются в настройках registry**, а не берутся из ответа registry. Служба токенов у разных
registry разная (Harbor не обязан быть связан с Keycloak, у Docker Hub отдельный хост), и адрес из ответа чужого registry — это адрес, на который платформа отправила бы пароль.

В capability `agent-runtime-images` добавляется REQ-ARI-009 (ADDED), и тело registry получает необязательные поля:

- `login_type` — как получить токен: `basic` (запрос на `login_url` с Basic из секрета registry) или `anonymous` (без учётных данных, для публичных образов);
- `login_url` — адрес запроса токена, например `https://harbor.corp/service/token?service=harbor-registry&client-id=platform&offline_token=true`;
- `token_field` — поле JSON-ответа, в котором лежит токен (по умолчанию `token`).

Получив `401` с вызовом `Bearer`, платформа запрашивает токен по `login_url` (добавив `scope` из вызова registry, если его нет в адресе) и повторяет запрос с `Authorization: Bearer <токен>` —
для проверки манифеста, списка репозиториев и списка тегов. Registry без этих полей, который требует токен, получает понятный отказ «задайте login_url в настройках registry».
Токен живёт один вызов, не логируется и не сохраняется. Форма registry получает три поля.

Не входят: кэш токенов между вызовами; получение адреса службы токенов из ответа registry; OAuth2-вариант (`POST` с `grant_type`); запуск Job'а.
