# Инструкция по созданию агрегированных сценариев развертывания

Функциональность заключается в возможности объединения нескольких сценариев развертывания (playbook) в единый, агрегированный.

Например:

```
"INVOKE_FP_AND_SMOKES": {
    "id": 22,
    "nestedPlaybooks": ["FP_CONF_CHECK", "WAS_SMOKE"]
}
```

После подобной настройки в файле environment.json в разделе `playbooks_fpi` (или другом подобном вида `playbooks_*`), реконфигурация Deploy Job приведет к возникновению флага `INVOKE_FP_AND_SMOKES`, запуск которого будет инициализировать соответствующие сценарии развертывания (FP_CONF_CHECK, WAS_SMOKE).

Пример настройки агрегированного сценария (playbook) c названием `SHIFT_OK`.

```
"playbooks_fpi": {
      "SHIFT_OK": {
        "id": 1,
        "nestedPlaybooks": [
          "CLEANUP_FP_CONFIG",
          "MIGRATION_FP_CONF",
          "FP_CONF_CHECK",
          "DB_UPDATE",
          "IMPORT_ALL_PARAMS",
          "NGINX_DEPLOY",
          "NGINX_MM_DEPLOY"
          "NGINX_II_DEPLOY",
          "API_MANAGER_UPLOAD",
          "WMQ_UPDATE_FP",
          "OPENSHIFT_DEPLOY",
          "OPENSHIFT_INGRESS_EGRESS_DEPLOY",
          "WAS_RUN_AUTOTEST"
        ]
      },
      ...
```

Таким образом предоставляется возможность реализации произвольного набора механик, запускаемых в CDJE, путем активации соответствующей опции.
