# Поддержка версионирования конфигурационных файлов компонента Deploy tools (CDJE) в пользовательских дистрибутивах

> Доступно начиная с версии Platform V DevOps Tools (DOT) 1.8.

Версия указывается в формате [Семантического Версионирования (SemVer)](https://semver.org/lang/ru/): `x.y.z`.

## Описание функциональности

В файле [**distrib.yml**](k8s-configs-setup-and-manifests-arrangement.md) добавлен параметр `apiVersion`. В зависимости от значения (версии) параметра меняется набор выполняемых механик CDJE.

Пример:

```yaml
apiVersion: 1.0.0
release:
  version: r123
applications:
  app1:
    config_fp_name: app1
    deploymentUnit: app1
  app2:
    config_fp_name: app2
    deploymentUnit: app2
```

## Существующие версии

### 1.0.0

Принудительно выключаются следующие опции, даже если они были принудительно включены, в `pipeline-extras`:

```yaml
pipeline-extras:
    deploy-common-configmaps: 'false'
    deploy-common-secrets: 'false'
    filter-istio-se: 'false'
    filter-istio-vs: 'false'
```
