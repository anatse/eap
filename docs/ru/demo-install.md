# Установка демо на Linux

**[English](../../DEMO.md) · Русский**

Понадобятся Docker Engine и плагин Docker Compose v2. Комплект использует сеть хоста и фиксированные порты. Запускайте его на изолированной машине или ВМ со свободными портами 2233, 5173, 5432, 8080, 8081, 8200, 9000 и 9092.

**Только для ознакомления.** Сервер и SSH используют сеть хоста и привязаны к `0.0.0.0`; изолируйте экземпляр от недоверенных сетей, проверьте firewall. Vault демо работает в памяти: после перезапуска ранее зашифрованные credentials моделей, зеркал и registry могут стать нечитаемыми, даже если база и репозитории сохранились. Не подключайте реальные приватные репозитории и секреты. Managed execution и Kubernetes-валидация не развёртываются. Контейнеру seed также нужен интернет для установки утилит.

## Получить комплект демо

Рекомендуемый вариант — [проверенный релиз](https://github.com/anatse/eap/releases/tag/demo-20261203-54582d4). Скачайте оба файла, `eap-demo.tar.gz` и `eap-demo.tar.gz.sha256`, в пустой рабочий каталог. Выполните:

```sh
sha256sum -c eap-demo.tar.gz.sha256
mkdir eap-demo
tar -xzf eap-demo.tar.gz -C eap-demo
cd eap-demo
```

Продолжайте только при результате `eap-demo.tar.gz: OK`. [Опубликованный smoke-тест](https://github.com/anatse/eap/actions/runs/47145456754) относится к этому релизу, а не к текущему исходному дереву. Альтернативно можно упаковать checkout (нужны Git, Bash и tar):

```sh
git clone --depth 1 https://github.com/anatse/eap.git
cd eap
bash scripts/package-demo.sh > ../eap-demo.tar.gz
cd ..
mkdir eap-demo
tar -xzf eap-demo.tar.gz -C eap-demo
cd eap-demo
```

Текущий checkout использует изменяемые теги образов приложения. Этот вариант не равен проверенному релизу с закреплёнными digest; для подтверждения требуется новый smoke-тест.

## Запустить демо

```sh
docker compose -f docker-compose.demo.yml pull
docker compose -f docker-compose.demo.yml up -d --no-build
docker compose -f docker-compose.demo.yml ps -a
curl -fsS http://127.0.0.1:8080/healthz
curl -fsS -o /dev/null http://127.0.0.1:5173/
```

Дождитесь завершения `migrate`, `vault-init` и `seed` с кодом 0. Опубликованный релиз закрепляет образы `server` и `web` из [Docker Hub](https://hub.docker.com/r/anatolse/entegit) по digest. Smoke-тест выполнял анонимную загрузку; текущая доступность registry и сети может отличаться.

## Вход, MR и клонирование

Откройте http://127.0.0.1:5173. Войдите с логином `demo` и паролем `Demo-Password-1!`. В **Repositories** выберите `demo/sample-service`, откройте **Merge requests** и посмотрите изменение для проверки готовности приложения.

Для SSH добавьте публичный ключ в **SSH keys** и скопируйте команду со страницы `demo/hello-world`. SSH доступен на `127.0.0.1:2233`. Для HTTP создайте персональный токен и введите его в качестве пароля по запросу Git.

```sh
git clone http://127.0.0.1:8080/demo/hello-world.git
```

## Диагностика и дополнительная настройка

- До запуска проверьте `docker --version`, `docker compose version`, свободный диск, память и перечисленные порты. Compose v1 и `podman-compose` для комплекта не поддерживаются. Новых измерений полного стенда не проводилось.
- При ошибке смотрите `docker compose -f docker-compose.demo.yml ps -a` и журналы проблемного сервиса. Одноразовые сервисы инициализации должны завершаться с кодом 0. Проверьте порты и доступ к registry; не публикуйте журналы с секретами.
- Не меняйте адреса Keycloak и браузера по отдельности: несовпадение issuer может приводить к 401.
- Семантический поиск по умолчанию выключен. Дополнительная настройка описана в [руководстве по модели](https://github.com/anatse/eap/blob/main/docs/offline-embedding-model-bundle.md) и [главе развёртывания](https://github.com/anatse/eap/blob/main/docs/ru/manual/13-devops-and-deployment.md). Это справочники по текущему исходному дереву, а не подтверждение готовой среды исполнения в демо.

## Журнал, остановка и полный сброс

```sh
docker compose -f docker-compose.demo.yml logs --tail 100 server web seed
docker compose -f docker-compose.demo.yml down
```

Полный сброс выполняет `docker compose -f docker-compose.demo.yml down -v`. Команда удаляет демо-репозитории и базу. Обычная остановка сохраняет тома базы и репозиториев, но не ключ Vault в памяти; сохранность credentials не гарантируется. Keycloak доступен на порту 8081, PostgreSQL на 5432, Vault на 8200 и Kafka на 9092. Используйте демонстрационные учётные данные только в изолированном экземпляре.
