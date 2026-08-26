# Откат модели БД на произвольный TAG

Данный подход описывает исключительную ситуацию, которая возникает во время отладки модели базы данных. 
Не рекомендуется использовать данный подход в промышленных средах. 

:::{attention}
Подробнее про механизм отката DB_ROLLBACK можно прочитать в разделе [Операция отката Liquibase](/documents/CDJE-Liquibase/Liquibase-rollback.md).
:::

## Добавление модуля 

В репозитории common создать директорию "include" и разместить в ней файл [db_liq_rollback.yml](/documents/CDJE-Liquibase/resources/ext_point/db_liq_rollback.yml).

В environment.json необходимо подключить данный файл:

```json
{
  "pipeline_extensions": {
  /* ... */
    "DB_ROLLBACK_CUSTOM": {
      "$ref": "includes/db_liq_rollback.yml",
      "enable": true,
      "description": "Точка расширения для отката модели базы данных",
      "visible": true,
      "extend": {
        "before": ["START_DEPLOY"]
      },
      "withJobs": ["deploy"],
      "failJobOnError": true,
      "whenSelected": []
    }
  },
  /* ... */
}
```

Чтобы обеспечить возможность ручного ввода версии отката БД непосредственно через интерфейс Jenkins, добавьте кастомное строковое поле (String Parameters):

* Разместите в корне репозитория common файл `jenkins_ui_deploy.yml` .
* Заполните файл `jenkins_ui_deploy.yml` следующим содержимым:

  ```yaml
  fields_end:
    - name: ROLLBACK_TAG
      class: String
      defaultValue: 'not_found'
      description: Кастомное поле для установления тега отката БД
  ```

```{admonition}
Подробнее о создании кастомных полей см. в разделе [Расширение интерфейса пользовательскими полями](/documents/CDJE-Liquibase/cdje-custom-fields.md).
```

Установите имя `ROLLBACK_TAG`. Данное имя обрабатывается в точке расширения. Необходимо выполнить реконфигурации Jenkins job.

В данном поле указывается версия дистрибутива, на которую необходимо откатить модель базы данных: 

![jenkins_ui_exm.png](resources/jenkins_ui_exm.png)

Если версия не задана, то будет использоваться версия текущего дистрибутива.

```bash
if [ -z $LIQ_CUSTOM_TAG ] || [[ "$LIQ_CUSTOM_TAG" == 'not_found' ]]; then
  DB_VARS["$index,TAG"]=$(echo "$DISTRIB_VERSION" | sed -r 's/[,]+/_/g')_$(basename %{ '$'+'{' }%db_file})
else
  DB_VARS["$index,TAG"]=$(echo "$LIQ_CUSTOM_TAG" | sed -r 's/[,]+/_/g')_$(basename %{ '$'+'{' }%db_file})
fi
```

:::{attention}
Для отката на произвольный TAG дистрибутив должен содержать всю историю изменений (changeset) от точки отката до TAG.
:::
