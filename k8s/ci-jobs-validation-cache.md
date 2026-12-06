# Постоянный кэш validation Jobs

Манифест создаёт локальный PV/PVC для кэширования результатов сборки. Кэширование не включается автоматически: профиль image настраивается через динамический параметр `validation.build_profiles`, без перезапуска сервера. К каждому PVC Job получает только подкаталог UUID своего репозитория.

Перед созданием PV подготовьте каталог с правами UID 1000 — под ним запускается validation-контейнер:

```sh
sudo install -d -o 1000 -g 1000 -m 0750 /var/lib/platform-dev-stack/validation-sccache
kubectl apply -f k8s/ci-jobs-networkpolicy.yaml
kubectl apply -f k8s/ci-jobs-validation-cache.yaml
```

В административном интерфейсе динамических параметров задайте JSON-объект для точного image ref. Например, Rust image может использовать `sccache`, а другой image — `ccache` или свой cache tool:

```json
{
  "localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache": {
    "environment": {
      "RUSTC_WRAPPER": "sccache",
      "SCCACHE_DIR": "/var/cache"
    },
    "cache": {
      "claim_name": "validation-sccache",
      "mount_path": "/var/cache",
      "environment": {
        "SCCACHE_CACHE_SIZE": "6G"
      }
    }
  }
}
```

Профиль может задавать произвольные переменные сборочной среды. Для подключения PVC он указывает `claim_name`, путь монтирования и переменные cache tool; выбранный image должен содержать соответствующую программу. Неуказанный image запускается без дополнительных переменных и cache volume. Значения динамического параметра читаются при создании каждого Job.

Проверить повторное использование можно двумя последовательными validation Jobs одного репозитория и одинаковым набором входов, сравнив статистику cache tool в логах. Тест манифеста доказывает только конфигурацию Job, но не попадание в кэш.

PV закреплён за единственным локальным узлом `fedora`; для другого или многоузлового кластера нужен свой PV и правильная node affinity. PVC не должен содержать секреты, так как его содержимое доступно Job соответствующего профиля.
