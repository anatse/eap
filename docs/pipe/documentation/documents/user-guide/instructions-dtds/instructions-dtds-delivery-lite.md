# Использование консольной версии компонента Delivery Tools (DTDS)

## Общие сведения

Утилита командной строки **delivery_lite** может быть использована для:
* генерации файла конфигурации для последующей работы с Docker-образами;
* проверки на соответствие текущего окружения требованиям;
* склейки архивов party, vendor и owned;
* распаковки дополненного сторонними зависимостями owned-архива;
* сборки Docker-образов;
* загрузки Docker-образов в Docker registry и замены строк в файлах.

При необходимости можно расширить функциональность **delivery_lite**, добавив точки расширения. Подробнее про использование точек расширения в разделе [Точки расширения](#точки-расширения).

В зависимости от того, какая функциональность необходима, используются различные команды:

| Команда              | Описание                                                                              |
| -------------------- | ------------------------------------------------------------------------------------- |
| `generate_config`    | Генерации файла конфигурации                                                          |
| `dryrun`             | Проверка текущего окружения                                                           |
| `merge`              | Склейки архивов с зависимостями                                                       |
| `extract_zip`        | Распаковка дополненного архива                                                        |
| `build_docker_image` | Работа с Docker-образами                                                              |
| `build_product`      | Включает в себя склейку архива, последующую его распаковку и работу с Docker-образами |

> При запуске **delivery_lite** без команды или с некорректно указанной командой выводится ошибка:
>
> `Wrong parameter. Please, use 'build_product', 'generate_config',     'build_docker_image', 'extract_zip', 'merge' or 'dryrun'.`

Каждая из команд может быть дополнена необходимыми для ее работы параметрами.

Утилита командной строки **delivery_lite** также предоставляет возможность работать с зашифрованными утилитой ansible-vault секретами. Подробнее в разделе [Использование credentials](#использование-credentials).

В **delivery_lite** произведена стандартизация ошибок путем подключения библиотеки *lib-exception*. Подробнее в разделе [Стандартизация ошибок](instructions-dtds-delivery-guides.md#стандартизация-ошибок-в-инструментах-компонента-delivery-tools-dtds).

### Требования к окружению

Для успешной работы утилиты командной строки **delivery_lite** необходимо соблюсти следующие требования.
* Обязательные требования:
    + Версия Java должна соответствовать указанной в [системных требованиях](../../about/system-requirements.md);
    + Версия Python должна соответствовать указанной в [системных требованиях](../../about/system-requirements.md);
    + Все Dockerfile должны лежать в директориях `package/docker/<единица развертывания>`.
* Необязательные требования:
    + Наличие установленного пакета PyYAML версии, указанной в [системных требованиях](../../about/system-requirements.md);
    + Наличие установленной утилиты командной строки yq версии, указанной в [системных требованиях](../../about/system-requirements.md);
    + Наличие переменной `ANSIBLE_VAULT_PASSWORD_FILE` в окружении.

Соответствие текущего окружения требованиям можно проверить, запустив **delivery_lite** с флагом `dryrun`. Подробнее о функциональности dryrun можно узнать в разделе [Проверка окружения с помощью dryrun](#проверка-окружения-с-помощью-dryrun).

```bash
/your_path/delivery-lite/delivery_lite dryrun
```

## Сборка Docker-образов

Docker-образы могут быть собраны с помощью BuildKit или Docker.

Для успешного использования BuildKit необходимо убедиться в следующем:
1. Установлен клиент buildctl.
2. Задана переменная окружения `BUILDKITD_HOST`, отражающая соединение с запущенным демоном BuildKit. Например, `tcp://\<host>:\<port>`.

Варианты, как указать необходимый инструмент для сборки:
1. Передать непосредственно в скрипт параметр `--docker_tool` c нужным значением `'docker'` или `'buildkit'`. Примеры:

   ```bash
   /your_path/delivery-lite/delivery_lite build_docker_image --docker_tool 'docker' --workspace owned --config_path 'delivery-lite.yaml'
   ```

   ```bash
   /your_path/delivery-lite/delivery_lite build_product --docker_tool 'buildkit' --config_path 'delivery-lite.yaml' --push_images 'false'
   ```

2. Прописать в файле конфигурации поле `docker_tool` в разделе `build`. Пример:

   ```yaml
   build:
     docker_tool: docker
   ```

3. Можно не указывать ни один из приведенных выше параметров. В таком случае, если установлен buildctl, по умолчанию для сборки Docker-образов будет использоваться BuildKit. В противном случае будет использоваться Docker.

Локально собрать Docker-образы в консольной версии Delivery Tools можно двумя методами:
1. [Используя запуск с генерацией конфигурационного файла и проверкой окружения](#запуск-с-генерацией-конфигурационного-файла-и-проверкой-окружения);
2. [Используя запуск с генерацией конфигурационного файла и последовательным выполнением команд](#запуск-с-генерацией-конфигурационного-файла-и-последовательным-выполнением-команд).

### Запуск с генерацией конфигурационного файла и проверкой окружения

1. Первым шагом запустите скрипт для создания предварительно заполненного конфигурационного файла:

   ```bash
   /your_path/delivery-lite/delivery_lite generate_config
   ```

   Параметры:

   | Параметр              | Описание                                                                                                                             |
   | --------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
   | `--owned_distrib`     | Путь до owned части, опциональный параметр                                                                                           |
   | `--docker_file_masks` | Маски для Dockerfile (по умолчанию будут найдены все Dockerfile, находящиеся в папках с корнем **workspace**), опциональный параметр |
   | `--build_folder`      | Директория, из которой будет выполняться сборка (по умолчанию `package`), опциональный параметр                                      |
   | `--image_path`        | Путь, по которому будут выложены образы, например: `<...>/<...>/sol-test`, опциональный параметр                                     |
   | `--config_file`       | Имя файла конфигурации, по умолчанию **delivery-lite.yaml**, опциональный параметр                                                   |
   | `--push_images`       | Для выключения push необходимо прописать `false` (по умолчанию `true`), обязательный параметр                                        |

   Для запуска скрипта с расширениями создайте файл **extension_config.yaml** с необходимыми командами и добавить параметр, содержащий путь до этого файла `--extensions_config_path extension_config.yaml`.

   Подробнее об использовании точек расширения в разделе [Точки расширения](#точки-расширения).

   Пример конфигурационного файла:

   ```yaml
   extensions:
     - stage: 'Rebuild_docker' # наименование шага, для которого включается точка расширения
       phase: 'before'         # этап шага, на котором включается точка расширения
       cmd:
         - "ls -la $WORKSPACE/solution/auth-bin-*/package/bh/*/packages"
       tooling: # используемый в точках расширения инструментарий
         - python: "/Users/user/Library/Python/3.11/bin" # путь до бинарных файлов используемого в точках расширения инструментария
   ```

2. Следующим шагом внесите необходимые параметры в конфигурационный файл и запустить скрипт с флагом `dryrun`. Выполнится проверка окружения:

   ```bash
   /your_path/delivery-lite/delivery_lite dryrun
   ```

3. Далее необходимо запустить скрипт в директории с дистрибутивом с выделенными внутренними и внешними зависимостями:

   ```bash
   /your_path/delivery-lite/delivery_lite build_product --config_path 'delivery-lite.yaml' --push_images 'false'
   ```
   
   В таком случае скрипт будет запущен с параметрами по умолчанию:
   | Параметр      | Значение по умолчанию                           |
   | ------------- | ----------------------------------------------- |
   | `--workspace` | `owned`                                         |
   | `--report`    | `./Report.json`                                 |
   | `--archives`  | Все архивы в папке, которые имеют свой POM-файл |

   Дополнительно здесь можно задать свои параметры, например:

   ```bash
   /your_path/delivery-lite/delivery_lite build_product --workspace /workspace --report ./Report.json --archives '["test_mapping-0.15-distrib.vendor.zip", "test_mapping-0.15-distrib.party.zip", "test_mapping-0.15-distrib.owned.zip"]' --push_images 'false'
   ```

### Запуск с генерацией конфигурационного файла и последовательным выполнением команд

1. В директории с разобранным дистрибутивом вызвать `merge` для архивов party, vendor и owned. Директория должна содержать не более одного архива каждого типа: party, vendor и owned. Пример:

   ```bash
   /your_path/delivery-lite/delivery_lite merge
   ```

   Кроме того, параметры можно передать напрямую. Архивы должны передаваться в порядке `<party>, <vendor>, <owned>`.

   ```bash
   /your_path/delivery-lite/delivery_lite merge --report ./Report.json --archives '["test_mapping-0.15-distrib.party.zip", "test_mapping-0.15-distrib.vendor.zip", "test_mapping-0.15-distrib.owned.zip"]'
   ```

2. Распаковать дополненный зависимостями owned-дистрибутив вручную или через консоль при помощи скрипта **extract_zip**. Скрипт распакует все архивы, имеющие POM-файл с соответствующим именем.
   Например, можно распаковать в папку owned, воспользовавшись командой:

   ```bash
   /your_path/delivery-lite/delivery_lite extract_zip --zip_file test_mapping-0.15-distrib.owned.zip --target_dir owned
   ```

3. Запустить скрипт для создания предварительно заполненного конфигурационного файла:

   ```bash
   /your_path/delivery-lite/delivery_lite generate_config
   ```

4. Запустить скрипт для сборки образов:

   ```bash
   /your_path/delivery-lite/delivery_lite build_docker_image --workspace owned --config_path 'delivery-lite.yaml'
   ```

### Список параметров для запуска скрипта сборки Docker-образов

Список параметров для запуска скрипта **build_docker_image.py** (все параметры необязательные):

| Параметр                 | Описание                                                                                                                                                 |
| ------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `docker_tool`            | builder для сборки: Docker или BuildKit                                                                                                                  |
| `registry`               | Ссылка на реестр                                                                                                                                         |
| `registry_path`          | Путь до публикуемого образа                                                                                                                              |
| `user`                   | Логин                                                                                                                                                    |
| `password`               | Пароль                                                                                                                                                   |
| `workspace`              | Папка, в которой выполняется поиск Dockerfile                                                                                                            |
| `docker_file_paths`      | Массив масок с Dockerfile, относительно workspace, по умолчанию **/Dockerfile                                                                            |
| `docker_exclude`         | Исключаемые пути с Dockerfile                                                                                                                            |
| `push_images`            | Выполнение `push` после сборки образов (по умолчанию `true`)                                                                                             |
| `config_path`            | Путь к файлу конфигурации в формате YAML (опциональный параметр, имеет приоритет над параметром `args`)                                                  |
| `args`                   | Параметр с конфигурацией для каждого образа                                                                                                              |
| `extensions_config_path` | Путь к файлу конфигурации точек расширения **extension_config.yaml**, подробнее в разделе [Точки расширения](#точки-расширения)                          |
| `secrets_path`           | Путь к файлу в формате YML с credentials, используемыми в **delivery_lite**, подробнее в разделе [Использование сredentials](#использование-credentials) |

Параметр `args` можно передавать из консоли или файлом конфигурации.
Ключ для Docker-образа формируется из имени директории, в которой он находится, и хеша Dockerfile.
Пример конфигурации:

```yaml
build:
   docker_tool: docker
   tags:
      - latest
      - my_tag
   build_args:
      BASE_IMAGE: <host-name>/<...>/<...>/base/rhel_openjdk11:86
      BASE_IMAGE_STAGE: <host-name>/<...>/<...>/base/rhel_openjdk11:86
   context: (.*/package)/
   registries:
      - reg1
      - reg2
push:
   image_path: <...>/<...>/sol-test/lnse
   registries:
      - reg1
      - reg2

images:
   data-dictionary-load:<...>:
      image_name: data-dictionary-load
      build:
         tags:
            - latest
            - my_tag
         build_args:
            BASE_IMAGE: <host-name>/<...>/<...>/base/rhel_openjdk11:86
            BASE_IMAGE_STAGE: <host-name>/<...>/<...>/base/rhel_openjdk11:86
         context: (*/some_pattern)
      push:
         image_path: sbt_dev/ci90000011_run4c_dev/sol-test/lnse
   data-dictionary-manage:<...>:
      image_name: data-dictionary-manage
      build:
         build_args:
            BASE_IMAGE: <host-name>/<...>/<...>/base/rhel_openjdk11:86
            BASE_IMAGE_STAGE: <host-name>/<...>/<...>/base/rhel_openjdk11:86
         registries:
            - reg1
            - reg2
      push:
         registries:
            - reg1
            - reg2
         image_path: <...>/<...>/sol-test/lnse
```

### Выгрузка Docker-образов

Чтобы при сборке образы выгружались в registry, необходимо указать несколько дополнительных параметров в вызове скрипта. Пример:

```bash
 /your_path/delivery-lite/delivery_lite build_product --workspace owned --report ./Report.json --archives '["test_mapping-0.15-distrib.party.zip", "test_mapping-0.15-distrib.vendor.zip", "test_mapping-0.15-distrib.owned.zip"]' --registry '<...>' --user 'login' --password 'pass' --registry_path '<...>/<...>/sol-test/lnse'
```

где:

| Параметр          | Описание                                                                                           |
| ----------------- | -------------------------------------------------------------------------------------------------- |
| `--registry`      | URL, по которому выполняется аутентификация (например, `\<host-name>`)                             |
| `--registry_path` | Путь до репозитория, в который требуется выгрузить образ                                           |
| `--user`          | Логин учетной записи registry                                                                      |
| `--password`      | Пароль учетной записи registry (если не указан, то скрипт выведет запрос на ввод пароля в консоли) |

Если был выбран BuildKit, то при выполнении команды `push` для собранных образов в registry становится доступна опция кеширования. Если требуется сохранить результаты сборки в кеш в registry, то необходимо в конфигурационном файле указать поле `cache_path` в разделах на выбор:
1. В разделе `push`. Пример:

   ```yaml
   build:
   (parameters for build)
   push:
   image_path: <...>/<...>/sol-test/lnse
   cache_path: <...>/<...>/cache
   registries:
      - reg1
      - reg2
   ```

2. В разделе `images` в каждом подразделе `push` образа. Пример:

   ```yaml
   images:
   data-dictionary-load:<...>:
      image_name: data-dictionary-load
      build:
         (parameters for build)
      push:
         image_path: <...>/<...>/sol-test/lnse
         cache_path: <...>/<...>/cache
   data-dictionary-manage:<...>:
      image_name: data-dictionary-manage
      build:
         (parameters for build)
      push:
         registries:
         - reg1
         - reg2
         - registry: <host-name>
            registry_api: <host-name>/nexus
         image_path: <...>/<...>/sol-test/lnse
         cache_path: <...>/<...>/cache
   ```

В разделе `push` значения `registries` заполняются одним из двух возможных способов:
- как строки, в которых указывается `registry` (обратная совместимость);
- как список map, в котором можно указать сам `registry`, а в поле `registry_api` — ссылку на API Nexus, по которому будут формироваться ссылки на манифесты образов и манифесты с аннотациями.

### Результат сборки

Результат сборки выводится в файл `report_info.json` в формате:

```text
    {
    "data-dictionary-service:<...>": {
        "image_name": "data-dictionary-service",
        "old_hash": "<...>",
        "build_status": "true",
        "image_paths": [
            "<host>/<...>/<...>/sol-test/lnse/data-dictionary-service:test-all-solutions-1-1680-repacked-1930",
            "<host>/<...>/<...>/sol-test/lnse/data-dictionary-service:<...>"
        ],
        "new_hash": "<...>",
        "push_status": "true"
    },
      "image_with_hash2": { ... }
    }
```

## Генерация файла конфигурации

Входные параметры функции генерации файла конфигурации:

| Параметр              | Описание                                                                                                                                                                                                           |
| --------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `--owned_distrib`     | Путь до owned-части                                                                                                                                                                                                |
| `--docker_file_masks` | Маски, по которым собирается Dockerfile, по умолчанию '**/Dockerfile'                                                                                                                                              |
| `--build_folder`      | Папка, относительно которой выполняется сборка (по умолчанию `package`). Относительный путь до нее попадет в раздел `context`. Если передать в поле `''`, `context` в разделе конфигурационных файлов будет пустым |
| `--registry_path`     | Путь, определяющий, куда выкладывается образ через `push`                                                                                                                                                          |
| `--config_file`       | Имя файла конфигурации, по умолчанию **delivery-lite.yaml**                                                                                                                                                        |

Пример вызова генератора конфигурационных файлов:

```
/your_path/delivery-lite/delivery_lite generate_config --workspace "/Users/<...>/IdeaProjects/your_unpacked_distrib_folder"
```

## Замена строк в файлах

### Локальный запуск замены строк

Для локального запуска необходимо выполнить в следующую команду:

```bash
/your_path/delivery-lite/delivery_lite file_resolver --file_masks '["**/*.yml\", "**/*.yaml"]' --mappings '{"Alex:[0-9a-f]*":"Alex:111"}'
```
где:

| Параметр     | Описание                                                                                                                                   |
| ------------ | ------------------------------------------------------------------------------------------------------------------------------------------ |
| `file_masks` | Маски файлов, в которых нужно произвести замену. Маска должна быть в виде абсолютного пути, например, `/Users/user/package/conf/**/*.yaml` |
| `mappings`   | Структура ключ-значение: <br> ключ — это паттерн для замены; <br> значение — строка, которую нужно поставить                               |

### Запуск замены строк в виде модуля скрипта

Для запуска скрипта в виде модуля требуется вызвать метод `replace(file_masks, mappings)`.

Ниже приведен пример передаваемых в метод параметров `file_masks`, `mappings`:

```jinja
file_masks = ["**/*.yml", "**/*.yaml", "testPackage/**/*.yaml"]
mappings = {'{{ registry }}{{ *registry_path* }}/fluent-bit@sha256:[0-9a-f]*' : '{{ registry }}/<...>'}
```

## Использование credentials

Использовать credentials в **delivery_lite** можно двумя способами:

1. Непосредственно передавать в запускаемый скрипт с помощью параметров `user` и `password` для работы с registry, например:

   ```bash
   /your_path/delivery-lite/delivery_lite build_docker_image --workspace owned --config_path 'delivery-lite.yaml' --user 'login' --password 'password'
   ```

   > В этом случае точки расширения можно cконфигурировать, используя параметр `cmd`. Также в точках расширения credentials не будут доступны для использования.

2. Хранить в зашифрованном YML-файле и передавать в скрипт параметр `secrets_path`, в котором передавать YML-файл с зашифрованными credentials. Например:

   ```bash
   /your_path/delivery-lite/delivery_lite build_product --config_path 'delivery-lite.yaml' --secrets_path '/Users/user/secrets/creds.yml'
   ```

   > В случае, когда одновременно переданы параметры `secrets_path` и, например, `user` и `password`, наибольший приоритет будет у параметра `secrets_path`.

Для хранения и последующего использования credentials необходимо:
1. Создать пароль для шифрования данных в YML-файле с credentials и сохранить его в TXT-формате в файловой системе.

   > Требования к длине пароля и использованию в нем цифр и специальных символов отсутствуют. Пароль хранится и используется пользователем для локального запуска **delivery_lite**.

2. Установить переменную окружения `ANSIBLE_VAULT_PASSWORD_FILE` c абсолютным путем до TXT-файла с паролем, например:

   ```bash
   export ANSIBLE_VAULT_PASSWORD_FILE=/Users/user/secrets/pass.txt
   ```

3. Создать YML-файл с credentials, используя шаблон:

   ```yaml
   nexus_login: nexus_login                        # логин для работы с Nexus3
   nexus_password: nexus_password                  # пароль для работы с Nexus3
   maven_central_login: maven_central_login        # логин для работы с Nexus central, необязательный параметр
   maven_central_password: maven_central_password  # пароль для работы с Nexus central, необязательный параметр
   docker_login: docker_login                      # логин для работы с Docker registry
   docker_password: docker_password                # пароль для работы с Docker registry
   clone_extension_creds_ssh: |                    # SSH-ключ для клонирования точек расширения из сторонних репозиториев
     -----BEGIN OPENSSH PRIVATE KEY-----
     openssh private key
     -----END OPENSSH PRIVATE KEY-----
   ssh_path: '/Users/user/secrets'                 # путь до директории, в которой хранятся файлы с SSH-ключами, необязательный параметр
   ```

   > При заполнении файла необходимо называть credentials как в примере: для работы с Docker — **docker_login**, для работы с Nexus — **nexus_login** и т.д.
   > При отсутствии параметра `ssh_path` файлы с SSH-ключами будут сохранены в текущей директории в поддиректории `secrets`.

4. Зашифровать YML-файл с credentials с помощью утилиты командной строки `ansible-vault`, используя ранее созданный пароль для шифрования:

   ```bash
   ansible-vault encrypt '/Users/user/secrets/creds.yml'
   ```

5. Передать зашифрованный YML-файл с credentials в вызываемый скрипт. Например:

   ```bash
   /your_path/delivery-lite/delivery_lite build_product --config_path 'delivery-lite.yaml' --secrets_path '/Users/user/secrets/creds.yml'
   ```

   > При отсутствии в запускаемом скрипте параметра `secrets_path` credentials из файла в **delivery_lite** и в подключенных точках расширения использоваться не будут.

## Точки расширения

### Подключение точек расширения

При необходимости можно добавить дополнительную логику, использовав функциональность точек расширения.
Точки расширения — это произвольные скрипты на разных этапах работы **delivery_lite**. Для использования точек расширения необходимо создать файл `extension_config.yaml` и добавить в него конфигурацию одного из трех видов:

```yaml
extensions:
- cmd: # параметр, в котором указываются `bash`-команды в виде списка строк
    - 'echo "Запущена точка расширения для стадии $phase шага $stage"'
  stage: 'Rebuild_docker'  # наименование этапа, для которого включается точка расширения
  phase: 'before'          # фаза этапа, на котором включается точка расширения
  tooling:                 # параметр для перечисления используемых инструментов и путей к ним
    - python: "/Users/user/Library/Python/3.11/bin" # путь до бинарных файлов используемого в точках расширения инструментария
```

> Команды, перечисленные в качестве значений параметра `cmd`, выполняются последовательно. Если при выполнении какой-то команды произошла ошибка, скрипт, в котором подключены точки расширения, завершится с ошибкой.

```yaml
extensions:
# конфигурация для точки расширения, код которой находится в загружаемом скрипте
- name: script
  repo: ssh://git@space:7998/cije/test--repo.git      # URL репозитория, в котором находится файл с точкой расширения
  branch: DTDS-25                                     # ветка в репозитории, где находится файл с точкой расширения
  script_name: test.sh                                # имя файла с точкой расширения
  stage: 'Rebuild_docker'                             # наименование этапа, для которого включается точка расширения
  phase: 'after'                                      # фаза этапа, на котором включается точка расширения
  tooling:                                            # параметр для перечисления используемых инструментов и путей к ним
    - python: "/Users/user/Library/Python/3.11/bin"   # путь до бинарных файлов используемого в точках расширения инструментария
```

```yaml
extensions:
# конфигурация для точки расширения, код которой находится в скрипте, хранящемся вместе с конфигурацией
- cmd:
    - "chmod +x $WORKSPACE/transform.sh && $WORKSPACE/transform.sh"  # команда запуска скрипта
  stage: 'Rebuild_docker'                                            # наименование этапа, для которого включается точка расширения
  phase: 'before'                                                    # фаза этапа, на котором включается точка расширения
  tooling:                                                           # параметр для перечисления используемых инструментов и путей к ним
    - python: "/Users/user/Library/Python/3.11/bin"                  # путь до бинарных файлов используемого в точках расширения инструментария
```

Список доступных этапов (`stage`):
- `Rebuild_docker` — пересборка Docker-образов.

Список фаз (`phase`):
- `before`;
- `after`.

### Tooling в точках расширения

В подключаемых точках расширения доступны для использования tools из раздела `tooling` конфигурационного файла **extension_config.yaml**.
Для работы с инструментами необходимо прописать в разделе `tooling` для каждого из используемых инструментов путь до их бинарных файлов:

```yaml
extensions:
  tooling: # параметр для перечисления используемых инструментов и путей к ним
    - python: "/Users/user/Library/Python/3.11/bin" # путь до бинарных файлов используемого в точках расширения инструментария
```

Указанный путь для каждого из инструментов будет добавлен в `PATH` операционной системы.

### Credentials в точках расширения

В подключаемых точках расширения доступны для использования все credentials из переданного через параметр `secrets_path` YML-файла.
Credentials типа `username with password` доступны в качестве переменных окружения.
Для credentials типа `ssh with private key` в окружении доступны переменные, содержащие путь до файла с приватным SSH-ключом.
Подробнее в разделе [Использование сredentials](#использование-credentials).

## Проверка окружения с помощью dryrun

Перед запуском основной функциональности сборки Docker образов есть возможность выполнить проверку окружения. Для это при запуске необходимо указать флаг `dryrun`:

```bash
/your_path/delivery-lite/delivery_lite dryrun
```

> При отсутствии прав на запуск скрипта необходимо выполнить следующую команду: `chmod +x /your_path/delivery-lite/src/scripts/dry_run.sh`

В проверку окружения входит следующее:

* Проверка наличия OpenJDK на машине.
* Проверка того, что установленная на машине версия OpenJDK выше 1.8.
* Проверка наличия Python 3 на машине.
* Проверка того, что установленная на машине версия Python 3 равна или выше версии 3.6.
* Проверка наличия на машине пакета PyYAML. Если пакета нет, скрипт попытается его установить.
* Проверка наличия в переменных окружения переменной `ANSIBLE_VAULT_PASSWORD_FILE`. Подробнее о переменной в разделе [Использование credentials](#использование-credentials).
* Попытка авторизации в registry.

Проверка окружения может быть выполнена частично (без авторизации в указанные `registries`) или полностью (c авторизацией в указанные `registries`):
- Для выполнения частичной проверки окружения достаточно запустить команду с флагом `dryrun` без передачи каких-либо параметров в качестве аргументов как в примере выше.
Тогда будут выполнены все проверки, кроме авторизации в registry, и скрипт завершит работу с сообщением: `"Required parameters are missing: <перечень обязательных параметров>"`.
- Для выполнения полной проверки окружения необходимо запустить команду с флагом `dryrun` и дополнительно передать несколько параметров в качестве аргументов.

### Необходимые параметры

Для передачи credentials можно указать следующие параметры: `user` и `password` или `secrets_path`. Подробнее в разделе [Использование credentials](#использование-credentials).

```bash
/your_path/delivery-lite/delivery_lite dryrun --user 'user' --password 'password'--registry_url 'registry_url'
```

Для передачи адресов registries, куда необходимо авторизоваться, можно указать следующие параметры: `registry` или `config_path`. Подробнее о правилах заполнения файла конфигурации можно прочитать в разделе [Генерация файла конфигурации](#генерация-файла-конфигурации).

```bash
/your_path/delivery-lite/delivery_lite dryrun --secrets_path '/Users/user/secrets/creds.yml' --config_path '/Users/user/delivery-lite/delivery-lite.yaml'
```

> При некорректной передаче параметров в скрипт ни одна проверка не будет выполнена. Скрипт завершится с ошибкой: `"Error: Invalid argument: <неверно указанный параметр>"`.
