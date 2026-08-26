# Пример управляемого выбора скриптов модели через Jenkins UI. Сценарий ручного поэтапного разворачивания плеч СУБД

Если в дистрибутиве указано несколько наборов скриптов, то для опциональных скриптов на стенде СУБД в выражении необходимо 
использовать обертку `lookup`:

```yaml+jinja
# Формирование 
dbscripts: "{{ lookup('vars', 'dbScriptsSi') if (isReplicator | default(false)) else lookup('vars', 'dbScriptsMain') }}"

# main
dbScriptsMain:
  - file: "package/db/db-scripts.zip"
    url: "{{ lookup('custom_vars', 'jdbc.db.main.url') }}"
    schema: "{{ lookup('custom_vars', 'jdbc.db.schema') }}"
    username: "{{ DB_MAIN_ADMIN_LOGIN }}"
    password: "{{ DB_MAIN_ADMIN_PASSWORD }}"
    no_db_suffix: true
    definitions:
      - "tablespace_t={{ lookup('custom_vars', 'jdbs.db.definitions.tablespace_t') }}"
      - "tablespace_i={{ lookup('custom_vars', 'jdbs.db.definitions.tablespace_i') }}"
      - "tablespace_l={{ lookup('custom_vars', 'jdbs.db.definitions.tablespace_l') }}"
      - "role={{ lookup('custom_vars', 'jdbs.db.definitions.role', default='as_admin') }}"
      - "user_name={{ DB_CURRATE_MAIN_ADMIN_LOGIN }}"

# standIn 
dbScriptsSi:
  - file: "package/db/db-scripts.zip"
    url: "{{ lookup('custom_vars', 'jdbc.db.si.url') }}"
    schema: "{{ lookup('custom_vars', 'jdbc.db.schema') }}"
    username: "{{ DB_STANDIN_ADMIN_LOGIN }}"
    password: "{{ DB_STANDIN_ADMIN_PASSWORD }}"
    no_db_suffix: true
    definitions:
     - "tablespace_t={{ lookup('custom_vars', 'jdbs.db.definitions.tablespace_t') }}"
     - "tablespace_i={{ lookup('custom_vars', 'jdbs.db.definitions.tablespace_i') }}"
     - "tablespace_l={{ lookup('custom_vars', 'jdbs.db.definitions.tablespace_l') }}"
     - "role={{ lookup('custom_vars', 'jdbs.db.definitions.role', default='as_admin') }}"
     - "user_name={{ DB_STANDIN_ADMIN_LOGIN }}"
```

Переменная `isReplicator` служит переключателем между `dbScriptsMain` и `dbScriptsSi`.

Значения параметров указываются в файле **custom_property.conf.yml** в репозитории приложения или в **common.conf.yaml** на весь стенд. 
 
В DOT предусмотрен механизм `sector`, который автоматизирует обновление параметра `isReplicator`, исключая необходимость ручной настройки.

Подробнее о секторах можно прочитать в разделе: [Common репозиторий. *_extra-директории](../CDJE-repositories-management/common-extra.md).

## Конфигурация sectors для выбора скриптов модели СУБД через Jenkins UI

1. В common-репозитории в файле **subsystem.json** добавьте блок `sector`.

```json 
{
  /* ... */
  "DEVOPS_TEST_FP_DZO": {
    "nexus_repo": "sbt_PROD",
    "groupId": "sbt_PROD.CI90000011_run4c",
    "sectorId": "CORE",
    "fpType": "bts",
    "fpi_name": "devops_test_fp",
    "fpi_name_ose": "test-fp",
    "artifactId": "CI00864929_AS_EFS_Installer_Test",
    "versionFilter": "D-01",
    "sector": [
      "main",
      "si"
    ]
  },
  /* ... */
}
```

В данном примере были добавлены секторы `main` и `si`, в которых будут фиксироваться состояния `isReplicator: true` и `isReplicator: false`.

2. Необходимо в репозитории **common** на уровне директории **ansible** или **hosts** добавить две директории: **extra_main** и **extra_si**:
![img.png](resources/img_common_repo_extra.png)

:::{attention}
Имя директории напрямую связано с именем сектора: `extra_<имя сектора>`.
:::

:::{attention}
В зависимости от того, как сконфигурирован продукт DOT, структура репозитория **common** может отличаться.

Может быть использована схлопнутая структура (отсутствие подкаталогов блок) и тогда директории **ansible**, **extra_main** и **extra_si** будут располагаться на верхнем уровне репозитория. 

Если используется блочная структура, то на верхнем уровне репозитория будут расположены каталоги блоков. 
Директория **ansible** уже располагается внутри блока, и, следовательно, на ее уровне нужно расположить директории **extra_main** и **extra_si**.
:::

3. Необходимо в директориях **extra_si** и **extra_main** добавить значения `isReplicator`.
Далее в директориях секторов нужно создать структуру репозитория **common**. 
Например, в файле **ansible/common.conf.yaml**
будет расположен параметр `isReplicator`.

![img.png](resources/common_repo_extra_ansible.png)

В папке сектора **extra_main/ansible/common.conf.yaml**:

```yaml
isReplicator: false
```

В папке сектора **extra_si/ansible/common.conf.yaml**:

```yaml
isReplicator: true
```

4. Чтобы включить функциональность посекторного конфигурирования приложений, необходимо в **environment.json**
добавить параметр `"sector":"true"`, после чего сделать реконфигурацию DOT и выполнить миграцию `MIGRATION_FP_CONFIG`.

На Jenkins UI появится элемент управления `sector`:     
![img.png](resources/img_common_repo_extra_jenkins_ui.png)

:::{attention}
При выборе нужного сектора в окружении DOT будет формироваться параметр  `isReplicator:` `true` / `false`, 
который во время выполнения этапа `DB_UPDATE` раскроет выражение Jinja2 в параметре `dbscripts`:

```yaml+jinja
dbscripts: "{{ lookup('vars', 'dbScriptsSi') if (isReplicator | default(false)) else lookup('vars', 'dbScriptsMain') }}"
```

Данный пример предполагает бинарное разветвление "или — или".

Например, если заменить параметр `isReplicator` типа `bool` на параметр `db_mode` типа `string`, это позволит построить многоуровневую логику
и расширить выражение Jinja2 на обработку трех значений:

```yaml 
dbscripts: "{{ lookup('vars', 'dbScriptsSi') + lookup('vars', 'dbScriptsMain') if (db_mode | default('all') == 'all') 
else (lookup('vars', 'dbScriptsSi') if (db_mode | default('all') == 'si') else lookup('vars', 'dbScriptsMain')) }}"
```

В папке сектора **extra_main/ansible/common.conf.yaml**:

```yaml
db_mode: 'main'
```

В папке сектора **extra_si/ansible/common.conf.yaml**:

```yaml
db_mode: 'si'
```

В папке сектора **extra_all/ansible/common.conf.yaml**:

```yaml
db_mode: 'all'
```

:::
