# Использования скрипта liquibase.sh из ScriptsHub как пример масштабируемого решения на стороне клиента по развертыванию модели базы данных

Данный подход применяется, когда администратор или разработчик решает отказаться от встроенного механизма 
развертывания модели БД и настроить собственный сценарий (скрипт) развертывания с возможностью дальнейшего масштабирования.

## ScriptsHub

**ScriptsHub** представляет собой коллекцию готовых технических решений (скриптов), размещенных в репозитории **pipeline** с релизами продукта Platform V DevOps Tools (DOT). Эти скрипты можно использовать как в DOT, так и в других системах CI/CD.

Скрипты **ScriptsHub** расположены по пути `./resources/ru/mycompany/ansible_sources/bash-scripts`:
![ScriptsHub](./resources/scriptsHubs.png)


## Точка расширения `DB_UPDATE`

Для обеспечения автоматизации процессов и масштабирования встроенного механизма `DB_UPDATE` 
возможно использование из **ScriptsHub** скрипта  **liquibase**. 
Для этого в репозитории **common** необходимо создать директорию **includes** и разместить в ней файл [db_update.yml](../CDJE-Liquibase/resources/ext_point/db_update.yml).

В **environment.json** требуется подключить указанный файл:

```json
{
  "pipeline_extensions": {
    /* ... */
    "DB_UPDATE": {
      "$ref": "includes/db_update.yml",
      "enable": true,
      "description": "Точка расширения развертывания модели БД DB_UPDATE",
      "visible": true,
      "extend": {
        "instead": ["DB_UPDATE"]
      },
      "withJobs": ["deploy"],
      "failJobOnError": true,
      "whenSelected": []
    }
  },
  /* ... */
}
```

После внесения изменений необходимо выполнить реконфигурации Jenkins job. 


### Описание функциональной возможности модуля `DB_UPDATE`

Модуль полностью воспроизводит логику работы встроенного механизма `DB_UPDATE`.

#### Описание сценария развертывания 

В модуль передается значение `dbscripts` из **distrib.yaml** в явном виде:

```yaml
parameters:
  DB_SCRIPTS: "%{ dbscripts | to_json | string }%"
```

:::{attention}
Конструкция `%{ }%` представляет собой отложенную шаблонизацию, которая выполняется в момент исполнения модуля,
а не на этапе шаблонизации **environment.json**.
:::

Содержимое `dbscripts` будет доступно в окружении точки расширения через переменную `DB_SCRIPTS`. 

:::{attention}
Благодаря реализации обработки `DB_SCRIPTS` вы можете создать собственную логику обработки и передать другую переменную 
с пользовательским содержимым и описанием.
:::

#### Использование чувствительных данных

Чувствительные данные (логины, пароли, сертификаты) передаются в модуль через параметр `allowedSecrets`:

```yaml
allowedSecrets:
  - DB # маска секрета
  - db  
  - gateway_client_cer # сертификаты опциональны, если используется TCPS  
  - gateway_client_key
  - gateway_client_keystore
  - ssl.jdbc.keyStorePassword
  - ssl.jdbc.trustStorePassword
  - ssl.jdbc.KeyStoreFromFile
  - ssl.jdbc.TrustStoreFromFile
  - TRUST_STORE_PASSWORD
  - KEY_STORE_PASSWORD
```

**Пример**:

`dbscripts` содержит чувствительные данные в формате `jdbc.db.xxx`:

```yaml
# Список архивов БД для SQL update
dbscripts:
   - file: "package/db/oracle-db.zip"
     url: "{{ lookup('vars', 'jdbc.url') }}"
     schema: "<Прикладная схема хранения>"
     username: "{{ lookup('vars', 'jdbc.db.user') }}"
     password: "{{ lookup('vars', 'jdbc.db.password') }}"
```

Необходимо выделить общую часть названия секрета (в данном случае `db`).

В этом случае в `allowedSecrets` достаточно указать общую часть:

```yaml
allowedSecrets:
  - db  
```

:::{attention}
В текущем примере заданы две маски `['db','DB']`, 
что является наиболее частой практикой для обозначения общих частей секретов.
:::


#### Внешние элементы управления 

Модуль содержит следующие параметры:

```yaml
parameters:
  LIQ_DATABASECHANGELOG: "{{ database_change_log_custom | default('LIQ_DATABASECHANGELOG')  }}"
  LIQ_DATABASECHANGELOGLOCK: "{{ database_change_log_lock_custom | default('LIQ_DATABASECHANGELOGLOCK') }}"
  LIQ_MAIN_CLASS: "{{ custom_liq_class | default('liquibase.integration.commandline.Main') }}"
  LIQ_UNZIP_DIR: "{{ distr_unpack_dir | default('/tmp/liquibase') + '/dbscripts/' }}"
  LIQ_LOG_PATH: "{{ playbook_dir }}/log"
  LIQ: "{{ scripts_hub }}/liquibase/install.sh"
  LIQ_DEFAULT_LOG_LEVEL: "{{ liquibase_log_level | default('INFO') }}"
  LIQ_LIST_NAMES: "0001_changelog;0002_changelog;0003_changelog;0004_changelog;0005_changelog;0006_changelog;0007_changelog;0008_changelog;0009_changelog;0010_changelog;0011_changelog;0012_changelog;0013_changelog;0015_changelog;0016_changelog"
  KEY_STORE_PATH: "%{ lookup('custom_vars', 'ssl.jdbc.KeyStoreFromFile',default='Not Found') }%"
  TRUST_STORE_PATH: "%{ lookup('custom_vars', 'ssl.jdbc.TrustStoreFromFile',default='Not Found') }%"
  LIQ_DB_LIST_IS_PARALLEL: "{{ liq_db_list_is_parallel | default('true') }}"
```

Эти параметры содержат значения по умолчанию. Конфигурация их не обязательна, 
но допустима при необходимости отклонения от базового сценария `DB_UPDATE`.

##### `LIQ_DATABASECHANGELOG`, `LIQ_DATABASECHANGELOGLOCK`

```yaml
parameters:
  LIQ_DATABASECHANGELOG: "{{ database_change_log_custom | default('LIQ_DATABASECHANGELOG')  }}"
  LIQ_DATABASECHANGELOGLOCK: "{{ database_change_log_lock_custom | default('LIQ_DATABASECHANGELOGLOCK') }}"
```

Для задания пользовательских названий технических таблиц используйте:
* `database_change_log_lock_custom` — устанавливает значение **databaseChangeLogLockTableName**;
* `database_change_log_custom` — устанавливает значение **databaseChangeLogLockTableName**.

 
##### `LIQ_MAIN_CLASS`

```yaml
parameters:
  LIQ_MAIN_CLASS: "{{ custom_liq_class | default('liquibase.integration.commandline.Main') }}"
```

Указывает main class Liquibase. Для задания пользовательского класса используйте:
* `custom_liq_class` — устанавливает main class, который будет использован для запуска из JAR-файла Liquibase.

##### `LIQ_UNZIP_DIR`

```yaml
parameters:
  LIQ_UNZIP_DIR: "{{ distr_unpack_dir | default('/tmp/liquibase') + '/dbscripts/' }}"
```

Задает директорию для хранения разархивированных скриптов. 
Параметр не регулируется переменными, но может быть переопределен в модуле.


##### `LIQ_LOG_PATH`, `LIQ_DEFAULT_LOG_LEVEL`

```yaml
parameters:
  LIQ_LOG_PATH: "{{ playbook_dir }}/log"
  LIQ_DEFAULT_LOG_LEVEL: "{{ liquibase_log_level | default('INFO') }}"
```

* `LIQ_LOG_PATH` — путь к логам Liquibase. Не регулируется переменными, но может быть изменен в модуле.
* `LIQ_DEFAULT_LOG_LEVEL` — уровень логирования Liquibase. Для задания пользовательского уровня используйте:
  * `liquibase_log_level` — задает уровень логирования.


##### `LIQ`

```yaml
parameters:
  LIQ: "{{ scripts_hub }}/liquibase/install.sh"
```

Явное подключение скрипта из `scripts_hub`. Параметр не регулируется переменными, но может быть заменен на пользовательский скрипт.

##### `LIQ_LIST_NAMES`

```yaml
parameters:
  LIQ_LIST_NAMES: "0001_changelog;0002_changelog;0003_changelog;0004_changelog;0005_changelog;0006_changelog;0007_changelog;0008_changelog;0009_changelog;0010_changelog;0011_changelog;0012_changelog;0013_changelog;0015_changelog;0016_changelog"
```

Содержит список файлов для поиска в ZIP-архиве changelog по маске. Обеспечивает обратную совместимость с `DB_UPDATE`. 
Параметр не регулируется переменными, но может быть переопределен в модуле.

##### `KEY_STORE_PATH`, `TRUST_STORE_PATH`

```yaml
parameters:
  KEY_STORE_PATH: "%{ lookup('custom_vars', 'ssl.jdbc.KeyStoreFromFile',default='Not Found') }%"
  TRUST_STORE_PATH: "%{ lookup('custom_vars', 'ssl.jdbc.TrustStoreFromFile',default='Not Found') }%"
```

Передают пути к JKS-файлам, необходимым для подключения к БД по протоколу TCPS. Обеспечивают обратную совместимость с `DB_UPDATE`.

##### `LIQ_DB_LIST_IS_PARALLEL` 

```yaml
parameters:
  LIQ_DB_LIST_IS_PARALLEL: "{{ liq_db_list_is_parallel | default('true') }}"
```

Включает параллельный режим для развертывания модели БД с параметром `db_list`. Для управления режимом используйте:

* `liq_db_list_is_parallel` — включает/отключает параллельный режим. По умолчанию включен.
