# Постоянный кэш Rust-сборок для validation Jobs

Кэш выключен, пока сервер не получил `APP_VALIDATION_SCCACHE_PVC`. Для локального одноузлового кластера этот claim использует постоянный диск Fedora узла, а не `/tmp`. В каждом Job кэш монтируется только в подкаталог UUID репозитория.

Перед созданием PV подготовьте каталог с правами UID 1000 — под ним запускается validation-контейнер:

```sh
sudo install -d -o 1000 -g 1000 -m 0750 /var/lib/platform-dev-stack/validation-sccache
kubectl apply -f k8s/ci-jobs-networkpolicy.yaml
kubectl apply -f k8s/ci-jobs-validation-cache.yaml
```

Задайте в окружении процесса сервера:

```sh
APP_VALIDATION_SCCACHE_PVC=validation-sccache
APP_VALIDATION_SCCACHE_CACHE_SIZE=6G
```

`APP_VALIDATION_SCCACHE_CACHE_SIZE` необязателен; без него действует лимит `sccache` по умолчанию. Изменение окружения требует перезапуска сервера пользователем. После перезапуска только образ `rust-validation` будет запускаться с `RUSTC_WRAPPER=sccache`; произвольные образы останутся без cache volume. Если имя claim не задано, validation Jobs работают как раньше.

Проверить реальное повторное использование можно двумя последовательными validation Jobs одного репозитория и одного набора Rust-входов: в логах второго Job сравнить `sccache --show-stats` (cache hits и compilations). Тест манифеста доказывает настройку Job, но сам по себе не доказывает cache hit.

Манифест закреплён за единственным локальным узлом `fedora`; для другого или многоузлового кластера нужен свой PV и правильная node affinity. Кэш ограничен одним каталогом на репозиторий, чтобы Job другого репозитория не получил к нему доступ.
