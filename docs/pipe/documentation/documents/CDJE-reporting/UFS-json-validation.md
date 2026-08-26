# Валидация конфигураций с помощью JSON-схем 

В корне репозитория стенда (**common**) находится папка `/schemas`, в которой собраны схемы, используемые для валидации файлов конфигураций и манифестов.

## Активация и режимы работы

Валидатор может работать в двух режимах:
+ `warning` — ошибки валидатора будут отображены в виде предупреждений, Jenkins job при наличии ошибок продолжает свою работу;
+ `fail` — ошибки валидатора приведут к падению Jenkins job.

Для активации валидатора необходимо в файле **_environment.json_** добавить параметр `kubePrecheck` с указанием необходимого режима работы или указать `off` для отключения валидатора:

```json
{
   "kubePrecheck": "warning"
}
```

Для активации валидатора при развертывании на виртуальные машины (ВМ) необходимо в файле **_environment.json_** добавить параметр `vmDeployPrecheck` с указанием необходимого режима работы или же указать `off` для отключения валидатора:

```json
{
  "vmDeployPrecheck": "warning"
}
```

### Указание пути к схемам при развертывании на ВМ

#### Указание пути к схемам с использованием параметра `vmSchemasPath` в environment.json

```json
{
  "vmSchemasPath": "{%- set subpath = (platformRelease + '/' + schemasVersion) if schemasVersion is defined else ((schemas[platformRelease] | default(schemas['default'])) | default('')) -%}{{ 'schemas/' + subpath + ('' if not subpath or subpath.endswith('/') else '/') + 'vm/schemas.json' }}"
}
```

Если в environment.json параметр `vmSchemasPath` не указан, используется каталог по умолчанию `/schemas/vm/schemas.json`.

### Настройка для externalSecrets.yml

В файле version.conf указать версию точки расширения:

```properties
pipelineExtensionVersion=release_extensions/D-01.01.021
```

В файле environment.json добавить файл сценария (playbook) для проверки externalSecrets.yml:

```json
{
  "pipeline_extensions": {
    "VM_RESOURCES_CHECK": {
      "enable": true,
      "description": "Проверки достаточности ресурсов для развертывания на VM",
      "extend": {
        "after": [
          "FP_CONF_CHECK",
          "DRY_RUN"
        ]
      },
      "withJobs": [
        "deploy"
      ],
      "failJobOnError": true,
      "timeout": 500,
      "whenSelected": [
        {
          "and": [
            "VM_STOP"
          ],
          "or": [
            "ForceCheck",
            "FP_CONF_CHECK",
            "DRY_RUN"
          ]
        },
        {
          "and": [
            "VM_START"
          ],
          "or": [
            "ForceCheck",
            "FP_CONF_CHECK",
            "DRY_RUN"
          ]
        },
        {
          "and": [
            "VM_DEPLOY"
          ],
          "or": [
            "ForceCheck",
            "FP_CONF_CHECK",
            "DRY_RUN"
          ]
        }
      ],
      "action": {
        "load": {
          "file": "vmResourceCheckScript.groovy",
          "parameters": {
            "debug": false
          },
          "versionConfParameter": "pipelineExtensionVersion"
        }
      }
    }
  }
}
```

### Настройка для .conf файлов

В `/schemas/schemas.json` указывается, какие схемы используются для проверки определенных conf-файлов:

```json
[ 
  {
    "include": "deployDirectory/**/properties/*conf",
    "schema": "main_schema_conf_strict.json"
  },
  {
    "include": "deployDirectory/**/properties/*conf",
    "schema": "jdbc_strict.json"
  },
  {
    "include": "deployDirectory/**/properties/*conf",
    "schema": "web_strict.json"
  }
]
```

В `/schemas/schemas-openshift.json` указывается, какие схемы используются для проверки определенных манифестов:

```json
[
  {
    "include": "openshiftNew/**/*.yaml",
    "schema": "main_schema_openshift_strict.json"
  },
  {
    "include": "deployDirectory/**/*.yaml",
    "schema": "main_schema_openshift_strict.json"
  }
]
```

| Имя параметра   | Значение параметра |
| :---      | --- |
| `exclude` | **Ant glob** паттерн для исключения файлов  |
| `include` | **Ant glob** паттерн файлов для проверки    |
| `schema`  | Схема (включена по умолчанию), которой будут валидироваться указанные конфигурации |


## Настройка версионирования схем

Выбор пути к схемам настраивается через использование
параметра `schemasPath` в environment.json_ и _выбор в зависимости от
версии релиза платформы_.

Подробнее об указании в environment.json параметра `schemasPath`:

Если в environment.json параметр `schemasPath` не указан и отсутствует
секция `schemas`, используется каталог по умолчанию `/schemas`.

Параметр `schemasPath` представляет собой строку или Jinja-шаблон, который
должен раскрываться в путь к конфигурационным файлам валидатора
относительно корня дистрибутива стенда (common)
Пример:

```json
"schemasPath": "{{ 'schemas/' + schemasVersion + '/schemas*.json' }}",
```

> Более конкретный пример этого шаблона может быть приведен в
> Cookbook решения, для которого будет использована валидация


## Локальный запуск валидатора

Проверки валидатора можно запускать локально. В таком случае будут применяться следующие команды:

+ Сборка
    
    ```shell
    mvn clean install
    cd target
    ```  
+ Использование
    ```shell
    java -jar json-validator.jar -S -t filename.json -s schema.json -o out.txt
    ```

Ключ | Обязателен к указанию | Описание
--- | --- | ---
`-o`, `--out filename` | Нет           | Выполняет запись лог-файла в указанный файл
`-R`, `--recursive`    | **-R** или **-S** | Будет выполняться **рекурсивная проверка**
`-S`, `--strict`       | **-R** или **-S** | Проверка будет выполняться в обычном режиме
`-s`, `--schema filename` | Да | Используется для указания файла схемы
`-t`, `--target filename1 filename2 ...` | Да | Используется для указания файла для проверки

### Формат схем и файлов

Валидатор поддерживает `Draft-07` и способен работать с файлами:
+ _yaml_ 
+ _json_
+ _conf_ (Java Properties)

Conf-файлы обрабатываются как JSON-объекты, в связи с чем существуют некоторые ограничения.

В случае вывода ошибки типа:

```output
ERROR:  Не могу прочесть файл ansible/tmp/nexus/package/conf/config/parameters/fp_name.all.conf
org.codehaus.groovy.runtime.typehandling.GroovyCastException: Cannot cast object '!${global.var.name}' with class 'java.lang.String' to class 'java.util.Map'
```

Данное сообщение будет означать, что conf-файл заполнен некорректно, например, если название параметра является частью другого параметра:

```groovy
example-app.secret.volume.path.key.jks='/etc/config/ssl/mq.jks'
example-app.secret.volume.path.key.jks.pwd='/etc/config/ssl/pwd/ssl.ose.keyStore.mq.password'
```

Такую запись "превратить" в JSON невозможно. Правильно:

```groovy
example-app.secret.volume.path.key.jks.file='/etc/config/ssl/mq.jks'
example-app.secret.volume.path.key.jks.pwd='/etc/config/ssl/pwd/ssl.ose.keyStore.mq.password'
```

    
