# Эталонная цель AI-PSLC (срез 0.1)

Эталонный API реализован в `crates/pslc-reference`. Он использует отдельную базу PostgreSQL и не затрагивает Jenkins `dev-deploy-live` или общий runtime.

Запуск локально:

```sh
DATABASE_URL=postgres://platform:platform@127.0.0.1:5432/pslc_reference \
LISTEN_ADDR=127.0.0.1:18082 cargo run --locked -p pslc-reference
```

Создание объекта: `POST /objects` с JSON `{"id":"<uuid>","value":"initial"}`. Условная команда: `POST /objects/<uuid>/commands` с `idempotency_key`, `expected_version` и `value`. Квитанция читается через `GET /operations/<idempotency_key>`.

API атомарно обновляет объект только при совпадении версии и сохраняет квитанцию в той же транзакции PostgreSQL. Ключ операции сериализуется advisory lock'ом. Тот же ключ и тело возвращают сохранённую квитанцию; другой хеш тела получает HTTP 409. Тест `cargo test --locked -p server --test pslc_0_1` проверяет два разных ключа с одной исходной версией, повтор/конфликт и поиск квитанции после переподключения к БД.

Это эталонный протокол для проверки D1, а не production deployment adapter. Jenkins на `127.0.0.1:8090` доступен, но его текущий `dev-deploy-live` меняет файл и не предоставляет CAS с долговечной квитанцией.
