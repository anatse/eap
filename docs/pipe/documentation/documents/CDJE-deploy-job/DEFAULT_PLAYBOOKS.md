# Списки сценариев по умолчанию

Для Deploy job существует четыре вида списков сценариев по умолчанию:
- `DEFAULT_PLAYBOOKS_ENV` — список сценариев по умолчанию для среды развертывания;
- `DEFAULT_PLAYBOOKS_ENV_FLAG` — список сценариев по умолчанию для среды развертывания с созданием маркера;
- `DEFAULT_PLAYBOOKS_FP` — список сценариев по умолчанию для приложения;
- `DEFAULT_PLAYBOOKS_FP_FLAG` — список сценариев по умолчанию для приложения с созданием маркера.

## Добавление в Deploy job списков сценариев по умолчанию

Для того чтобы сценарии по умолчанию появились в Deploy job, необходимо в файл **environment.json** (DEPRECATED) добавить словарь `"playbooks_custom"` для среды развертывания:

```json
// [...]
    "dev_test": {
        "playbooks_custom": {
            // [...]
            "DEFAULT_PLAYBOOKS_ENV"         : {"id": 12,"description": "Запустить сценарии по умолчанию для среды развертывания"},
            "DEFAULT_PLAYBOOKS_ENV_FLAG"    : {"id": 13,"description": "Запустить сценарии по умолчанию для среды с созданием маркера"},
            "DEFAULT_PLAYBOOKS_FP"          : {"id": 14,"description": "Запустить сценарии по умолчанию для приложения"},
            "DEFAULT_PLAYBOOKS_FP_FLAG"     : {"id": 15,"description": "Запустить сценарии по умолчанию для приложения с созданием маркера"}
            // [...]
 },
    // [...]
// [...]
```

После изменения файла **environment.json** требуется выполнить реконфигурацию Deploy job посредством запуска сценария `WAS_FPI_UTIL_JOB_CONF` (перенастройка Jenkins job).

## DEFAULT_PLAYBOOKS_ENV

Данный список задается в конфигурационном файле **environment.json**:

```json
// [...]
    "playbooks_default": {
      "default": [ "WAS_SMOKE" ]
       // [...]
    }
// [...]
```

Запуск осуществляется посредством выбора соответствующего сценария.

Можно записывать параметр любым из двух способов: `"playbooks_default"` (как в примере) и `playbooks_default` (без кавычек).

## DEFAULT_PLAYBOOKS_ENV_FLAG

Данный список задается в конфигурационных файлах **environment.json** и **subsystems.json**:

```json
// [...] 
    "playbooks_default": {
      "marker": [ "WAS_SMOKE" ]
       // [...]
    }
// [...]
```

Прохождение сценариев из списка влияет на формирование маркера.

Запуск осуществляется посредством выбора соответствующего сценария.

## DEFAULT_PLAYBOOKS_FP

Данный список задается в файле **distrib.yml**:

```yaml
# [...]
    "playbooks_default":
      "default": [ "WAS_SMOKE" ]
       # [...]
# [...]
```

Запуск осуществляется посредством выбора соответствующего сценария.

## DEFAULT_PLAYBOOKS_FP_FLAG

Данный список задается в файле **distrib.yml**:

```yaml
# [...]
    "playbooks_default":
      "marker": [ "WAS_SMOKE" ]
       # [...]
# [...]
```

Прохождение сценариев из списка влияет на формирование маркера.

Запуск осуществляется посредством выбора соответствующего сценария.


> Фактически все списки сценариев создают маркеры.  
> При запуске Deploy job со сценарием `DEFAULT_PLAYBOOKS_ENV`, маркер будет выставляться на основании сценариев `playbooks_default.marker` (или `marker_success_playbooks`).  
> В случае отсутствия `playbooks_default.marker` (или `marker_success_playbooks`), маркер выставляется на основании тех сценариев, которые были прописаны в **environment.json**.
> для автоматического запуска сценарием `DEFAULT_PLAYBOOKS_ENV`.  
> В случае запуска Deploy job со сценарием `DEFAULT_PLAYBOOKS_ENV_FLAG`, маркер выставляется на основании `playbooks_default.marker`.

> Список `marker_success_playbooks` является устаревшим и не рекомендуемым к использованию.  
> В случае присутствия списков `playbooks_default.marker` и `marker_success_playbooks`, первый будет приоритетным.