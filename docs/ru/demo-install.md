# Установка демо на Linux

**[English](../../DEMO.md) · Русский**

Понадобятся Docker Engine и плагин Docker Compose v2. Комплект использует сеть хоста и фиксированные порты. Запускайте его на изолированной машине или ВМ со свободными портами 2233, 5173, 5432, 8080, 8081, 8200 и 9092.

## Получить комплект демо

Наличие опубликованного комплекта проверяйте на [странице релизов](https://github.com/anatse/eap/releases). Если в релизах нет `eap-demo.tar.gz`, соберите архив из репозитория. Для этого нужны Git, Bash и tar.

```sh
git clone --depth 1 https://github.com/anatse/eap.git
cd eap
bash scripts/package-demo.sh > ../eap-demo.tar.gz
cd ..
mkdir eap-demo
tar -xzf eap-demo.tar.gz -C eap-demo
cd eap-demo
```

Если архив уже скачан из релиза, выполните только последние три команды из каталога с архивом.

## Запустить демо

```sh
docker compose -f docker-compose.demo.yml pull
docker compose -f docker-compose.demo.yml up -d --no-build
docker compose -f docker-compose.demo.yml ps -a
curl -fsS http://127.0.0.1:8080/healthz
curl -fsS -o /dev/null http://127.0.0.1:5173/
```

Дождитесь завершения `migrate`, `vault-init` и `seed` с кодом 0. Compose закрепляет образы `server` и `web` из [Docker Hub](https://hub.docker.com/r/anatolse/entegit) по digest. Для загрузки образов достаточно анонимного доступа.

## Вход, MR и клонирование

Откройте http://127.0.0.1:5173. Войдите с логином `demo` и паролем `Demo-Password-1!`. В **Repositories** выберите `demo/sample-service`, откройте **Merge requests** и посмотрите изменение для проверки готовности приложения.

Для SSH добавьте публичный ключ в **SSH keys** и скопируйте команду со страницы `demo/hello-world`. SSH доступен на `127.0.0.1:2233`. Для HTTP создайте персональный токен и введите его в качестве пароля по запросу Git.

```sh
git clone http://127.0.0.1:8080/demo/hello-world.git
```

## Журнал, остановка и полный сброс

```sh
docker compose -f docker-compose.demo.yml logs --tail 100 server web seed
docker compose -f docker-compose.demo.yml down
```

Полный сброс выполняет `docker compose -f docker-compose.demo.yml down -v`. Команда удаляет демо-репозитории и базу. Keycloak доступен на порту 8081, PostgreSQL на 5432, Vault на 8200 и Kafka на 9092. Используйте демонстрационные учётные данные только в изолированном экземпляре.
