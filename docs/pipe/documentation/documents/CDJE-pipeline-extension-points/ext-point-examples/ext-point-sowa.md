# 4.1. Поддержка выгрузки конфигурации на VM

В разделе описан типовой подход к развертыванию конфигурации/приложения на виртуальной машине (VM) с использованием
модуля (точки
расширения).
В качестве примера рассмотрено развертывание конфигурации для Platform V SOWA.

## 4.1.1. Рекомендации по проектированию модуля

Любой модуль развертывания доставляет файлы/приложения из хранилища (директория/Nexus/Git)
на среду исполнения и уведомляет ее об изменениях.

Для сравнения, при использовании механики развертывания `NGINX_DEPLOY`:

1. Скачивается дистрибутив из Nexus.
2. В дистрибутиве по определенному пути обрабатываются файлы location.conf/upstream.conf.
3. Файлы c помощью Ansible/SSH доставляются на хост.
4. SynGX/Nginx на хосте при помощи bash отправляет запущенному процессу
   команду на применение новых конфигураций.

Предварительные шаги, чтобы начать проектирование модуля:

1. Определить среду исполнения:

- Определите протокол или инструмент для взаимодействия (например, kubectl/helm для Kubernetes или Curl).
- Решите, как будет проходить авторизация.

2. Определить цель работы модуля:

- Четко определите, что нужно сделать (развернуть приложение в Kubernetes, обновить балансировку в SynGX/Nginx и т.д.).
- Изучите документацию для понимания специфики работы с инструментом.

3. Определить способ хранения данных:

- Используйте проверенные подходы: храните профиль в дистрибутиве приложения (как манифесты Kubernetes) или в
  репозитории
  common (для эксплуатации).
- Выбор места хранения определяет ответственного за разработку и актуализацию профиля.

## 4.1.2. Проектирование выгрузки конфигурации профиля на Platform V SOWA

Platform V SOWA представляет собой приложение, развернутое на VM на базе Linux.
Взаимодействовать с VM можно по протоколу SSH, используя SSH-ключ или логин/пароль.
Взаимодействие с компонентом Platform V SOWA на VM осуществляется инструментом `sowa-config`.
`sowa-config` — это инструмент, поставляемый как часть продукта Platform V SOWA.
На момент разработки точки расширения инструмент содержал следующий набор аргументов и команд:

```bash
sowa-config --help
usage:
    --config <file_name> [--clean] [--log-type arg] [--log-level arg] [--quiet] [--environment file] [--test-config]
    --check-permissions [--quiet]
    --add-profile <profile_name> [--log-type arg] [--log-level arg] [--quiet]
    --del-profile <profile_name> [--clean] [--log-type arg] [--log-level arg] [--quiet]
    --show-profiles [--pids] [--plugins] [--log-type arg] [--log-level arg] [--quiet]
    --show-upstreams <profile_name> [--log-type arg] [--log-level arg] [--quiet]
    --change-upstreams <profile_name> <service_id> <file_name> [--log-type arg] [--log-level arg] [--quiet]
    --show-certificates <profile_name> (<service_id>) [--log-type arg] [--log-level arg] [--quiet]
    --status <profile_name> [--quiet]
    --run <profile_name> [--debug] [--log-type arg] [--log-level arg] [--host arg] [--port art] [--quiet]
    --stop <profile_name> [--force] [--kill] [--log-type arg] [--log-level arg] [--quiet]
    --quit <profile_name> [--log-type arg] [--log-level arg] [--quiet]
    --reload <profile_name> [--log-type arg] [--log-level arg] [--quiet]
    --restart <profile_name> [--log-type arg] [--log-level arg] [--quiet]
    --recovery <profile_name> [controller/system/config/profile] [--log-type arg] [--log-level arg] [--quiet] [--number]
    --stopall [--log-type arg] [--log-level arg] [--quiet]
    --runall [--log-type arg] [--log-level arg] [--quiet]
    --compile-config [--log-type arg] [--environment file] <file_name> <compile_file_name>
    --set-healthcheck <profile_name> <response_status> <body_content>
    --help

```

:::{warning}
Инсталляция Platform V SOWA может содержать другую версию `sowa-config`.
Обратитесь к актуальной документации продукта Platform V SOWA, изучите команды и обновите модуль под новые требования
самостоятельно.
:::

## 4.1.3. Профиль для Platform V SOWA

Профиль - это набор конфигурационных файлов для Platform V SOWA.

Профиль можно разделить на три части:

+ файлы конфигурации профиля;
+ стендозависимый файл конфигурации;
+ ресурсы (опционально сертификаты, статика, цепочки и так далее).

Такое разделение файлов является условным, так как конфигурация профиля может быть различной, a инструменты
Platform V SOWA в профиле поддерживают множество конструкций, включая include и шаблонизацию Jinja2.

Конфигурация и применение профиля осуществляется с использованием `sowa-config`:

```bash 
sowa-config --config temp_profile.yml -e list_value.yml
```

где
`temp_profile.yml` - это файл конфигурации профиля;
`list_value.yml` - это стендозависимый файлы конфигурации (содержит параметры, которые могут меняться от стенда к
стенду).

Пример `temp_profile.yml`:

```properties
profile: temp
version: 2.0.3
system:
  wrk_count: { { temp_wrk_count } }
  conn_count: { { temp_conn_count } }
  optional:
    thread_pools:
      - id: temp_async_io_pool
        threads_num: { { temp_async_io_pool_threads_num } }
        max_queue: { { temp_async_io_pool_max_queue } }
    async_io:
      directio_threshold: { { temp_async_io_directio_threshold } }
      write: True
      thread_pool_id: temp_async_io_pool
    wrk_user: sowactl
    server_names_hash_bucket_size: { { temp_server_names_hash_bucket_size } }
    server_names_hash_max_size: { { temp_server_names_hash_max_size } }
    underscores_in_headers: true
    strict_hostname_check: true
    log_level: { { temp_log_level } }

    # ******

    upstream_groups:
      - id: extgw
        !include: upstream.yml
  service_http_proxy:
    !include: **/services.yml
```

Пример `list_value.yml`:

```yaml
temp_wrk_count: 4
temp_conn_count: 4096
temp_async_io_pool_threads_num: 32
temp_async_io_pool_max_queue: 65536
#  ****
temp_log_level: 'info'
```

Ресурсы необходимо доставить на среду до вызова команды `sowa-config --config`.

Например, для ресурса `rules_file` в файле `temp_profile.yml` объявлен параметр `rules_file`:

```yaml
rules_file: postprocessor_rules.yml
```

где файл postprocessor_rules.yml должен быть доставлен непосредственно в хранилище профилей.
Таких файлов достаточно много и они отделены в категорию ресурсов, так как их требуется предварительно подготовить.

Пример профиля:

![Пример профиля для Platform V SOWA](../resources/ext_point_sowa_1.png)

Данный профиль фактически не является стандартом. Здесь приведен пример профиля реальной системы.
В зависимости от поставленной задачи, профиль может выглядеть значительно проще.
Самый популярный профиль состоит из одного файла.

## 4.1.4. Подготовка дистрибутива

Так как профиль для каждого приложения свой, и, полагаясь на опыт подменных механик (например, NGINX_DEPLOY),
можно сделать вывод, что в качестве хранилища лучше использовать дистрибутив приложения.

В данном разделе будет описан пример, как создать структуру дистрибутива с профилем и взаимодействовать с ней в модуле.

Потребуется создать дистрибутив в формате, приемлемом для CDJE, поместив в дистрибутив файлы профиля.

Файлы профилей необходимо будет поместить в состав дистрибутива по пути /package/conf/templates/sowa.
:::{important}
Данная директория указана аналогично расположению директорий IMPORT_*. Допустим выбор другой директории.

Обработка пути и его содержимого реализуется в модуле, поэтому возможна гибкая настройка расположения файлов в дистрибутиве.
:::

### Конфигурирование профиля Platform V SOWA из дистрибутива с одним профилем

Для этого в директорию /package/conf/templates/sowa необходимо поместить:

+ ZIP-архив с ресурсами и файла конфигурации профиля;
+ Cтендозависимые файлы конфигураций SOWA list_value.yml.

![Пример дистрибутива с профилями Platform V SOWA](../resources/ext_point_sowa_dist_one_PROFILE.png)

Сам профиль и его ресурсы помещаем в ZIP-архив, имя ZIP-архива должно совпадать с именем профиля.
ZIP-архив сделан в первую очередь, чтобы ограничить конфигурации которые не должны взаимодействовать с CDJE.
Также ZIP-архив без изменений доставляется на среду исполнения. Что дает преимущество в их доставки.

![Пример дистрибутива с профилями Platform V SOWA](../resources/ext_point_sowa_profile_temp.png)

Файл профиля должен совпадать с именем в профиле, в примере файл `temp.yml`. где temp это имя профиля.

:::{important}
Ограничение по именованию это условность которая нужна для упрощения кода модуля
:::

Cтендозависимые файлы конфигураций SOWA list_value.yml можно реализовать как файл-шаблон и наполнять его содержимое
динамически, используя файлы parameters/*.conf,
global.* .conf и.т.д.

Пример файла list_value.yml:

```yaml
#-----------------------------------------------------------------

# temp variables
temp_server_groups: {{temp_server_groups | default ([{"server": '...', "weight": '1' },{ "server": 'localhost:port', "weight": '1' } ])  | list  }}

#temp.yml
temp_log_level: { { temp_log_level | default('info') } }
temp_wrk_count: { { temp_wrk_count | default(4) | int } }
temp_conn_count: { { temp_conn_count | default(4096) | int } }
temp_port: { { temp_port | default('9443') | int } }
temp_certificate: { { server_certificate | default('server.cer') } }
temp_certificate_key: { { server_certificate_key | default('server.key') } }
temp_client_certificate: { { certificate_ca | default('ca.cer') } }
temp_verify_client: 'on'
temp_verify_depth: 2
temp_hostnames: { { temp_hostnames | default([ 'localhost','...' ]) | list } }

temp_async_io_pool_threads_num: { { temp_async_io_pool_threads_num | default('32') | int } }
temp_async_io_pool_max_queue: { { temp_async_io_pool_max_queue | default('65536') | int } }
temp_async_io_directio_threshold: { { temp_async_io_directio_threshold | default('4k') } }
temp_async_io_write: { { temp_async_io_write | default(true) | bool } }
temp_ssl_protocols:
  - { list: 'TLSv1.2' }

temp_server_names_hash_bucket_size: "'128'"
temp_server_names_hash_max_size: "'512'"

temp_listener_ciphers_new: "..."

# Управление сертификатами происходит путем комментирования строк в temp.yml
temp_client_certificate_comment_symbol: ''
temp_proxyssl_certificate_comment_symbol: ''

# удаленное логгирование Modsecurity
temp_remote_logging_host: localhost
temp_remote_logging_port: 514
temp_remote_logging_mds: "#"

#evh.yml
temp_evh_log_in_file: "on"

#valid-ip.data
temp_load_balancers: { { temp_load_balancers | default([ { "server": '...', "weight": '1' },{ "server": 'localhost:port', "weight": '1' } ])  | list } }


#valid-origins.data
temp_white_lists: { { temp_white_lists | default([ { "list": 'emp.test.ru' },{ "list": 'https://emp.test.ru' },{ "list": 'https://src-emp.test.ru' },{ "list": 'src.test.ru' } ]) | list } }

#proxy_ssl.yml
temp_proxyssl_ssl_use: 'true'
temp_proxyssl_ssl_certificate: { { client_certificate | default('client.cer') } }
temp_proxyssl_ssl_certificate_key: { { client_certificate_key | default('client.key') } }
temp_proxyssl_ssl_verify: "'on'"
temp_proxyssl_ssl_verify_depth: 2
temp_proxyssl_ssl_name: "'{{temp_proxyssl_ssl_name | default('server.test.ru') }}'"
temp_proxyssl_ssl_trusted_certificate: { { certificate_ca | default('ca.cer') } }

#upstream.yml
temp_upstream_ssl_use: 'true'
temp_upstream_healthcheck_enabled: 'true'
temp_upstream_check_interval: 3000
temp_upstream_check_interval_down: 12000
temp_upstream_fail_count: 3
temp_upstream_rise_count: 1
temp_upstream_drain_count: 1
temp_upstream_timeout: 5000
temp_upstream_healthcheck_port: 20000
temp_upstream_healthcheck_ssl_use: 'true'
temp_upstream_monitor_cookie: UFS-SESSION
temp_upstream_domain: { { temp_upstream_domain | default('.online.test.ru') } }
temp_upstream_reset_uri: /sm-uko/v1/session/create
#temp_upstream_max_age: -1
temp_upstream_slow_start: 3m
```

Данный файл можно мигрировать в репозиторий приложения, если в этом есть необходимость.
Миграция файла будет выполняться в соответствии с [инструкцией](../../CDJE-repositories-management/migration-fp-conf.md).
Файлы для первичной аутентификации агента в HashiCorp в виде шаблонов (/package/conf/templates/sowa) будут смигрированы
по аналогии
с [инструкцией](../../CDJE-deployment/CDJE-any_apps/vm-configuration.md).

### Добавления хоста Platform V SOWA в Inventory файлы Deploy tools (CDJE)

Также необходимо объявить группу хостов в inventory (или в `globalInventory`), в примере выше это группа `vm_sowa`.

Более подробно об этом можно прочитать в разделах:

+ [Использование globalinventory при развертывании](../../CDJE-pipeline-guides/using-the-global-inventory-for-deployment.md);
+ [Проверка inventory приложения по белым спискам (списку серверов полигона)](../../CDJE-pipeline-guides/checking-inventory-by-whitelisting.md).

Для того чтобы успешно доставить профиль на хост, его необходимо объявить в файле inventory в репозитории приложения
или в `globalInventory` репозитория common:

```ini
[vm_sowa]
{ IP_ADRESS_EXTERNAL } ansible_user="{{ sowa_ssh_user }}" ansible_ssh_private_key_file="{{ sowa_ssh_cred }}"
```

Секреты `sowa_ssh_user`, `sowa_ssh_cred` необходимо заранее объявить в файле pipeline_vault.conf:

```ini
# (имя секрета в Inventory)_key_base64=<...>
Обращение в секман в KV за секертом sowa_ssh_key
{% set secmanSowaSshKeyCreds = lookup('community.hashi_vault.hashi_vault', opsPathCommon  + 'sowa_ssh_key',namespace='', token=lookup('vars',credId)) %}
sowa_ssh_cred_key_base64={{ secmanSowaSshKeyCreds['secretKeyBase64'] | b64decode | b64encode }} 
sowa_ssh_user={{secmanSowaSshKeyCreds['secretUsername']}}
```

Подробнее об этом можно прочитать в [разделе](../../CDJE-hashicorp-integration/vault-conf.md).

### Настройка модуля (точки расширения) развертывания профиля Platform V SOWA из дистрибутива приложения

В environment.json необходимо объявить (модуль) точку
расширения [pipeline_extensions.yaml](../resources/pipeline_extensions.yaml).

Данная точка реализует развертывание профиля из дистрибутива, описанного выше.
В ней реализован режим `dryrun`, `run` и `instant-rollback`.

#### Точка расширение SOWA_PROFILE_DEPLOY. Элементы управления

Значения параметра `enable` определяется Jinja2-конструкцией.

```
"enable": "{{ (false if (PROFILE_NAME | default('undefined_profile_name') |lower) == 'undefined_profile_name' else true) | bool }}" ,
```

Условия активации точки — это наличие переменной `PROFILE_NAME` в окружении DOT.
Если переменная не найдена, вызов точки расширения будет игнорироваться,
что позволяет исключить ложные срабатывания точки расширения в тех дистрибутивах, где нет профиля Platform V SOWA.

Рекомендуем разместить данную переменную в дистрибутиве в файле distrib.yaml или custom_property.conf.yml.
Используя файл custom_property.conf.yml, можно добиться ручного управления имени и типа профиля из дистрибутива,
используя репозиторий приложения.

:::{important}
Можно обойтись и без параметра `PROFILE_NAME`.
Например, можно использовать `fileglob`:

```
{{ true if lookup('fileglob', 'distr_unpack_dir'/package/conf/templates/sowa/<profile_name>.zip) else false | bool }}
```

:::

В рассмотренном примере параметр `PROFILE_NAME` является входной точкой.
Он обозначает имя профиля и используется для формирования пути расположения его в дистрибутиве и на среде исполнения.
Такой подход позволяет расположить несколько профилей в дистрибутиве и дать возможность администратору определить, что и
каким образом необходимо
развернуть на среде исполнения.

##### Общие параметры запуска

Общие параметры выносятся в общий блок `parameters` точки расширения:

```json
{
  "parameters": {
    "PROFILE_NAME": "{{ (PROFILE_NAME | default('undefined_profile_name') | lower) }}",
    "SOWA_HOME": "{{ sowa_home_path | default('/home/sowacfgdpl/') }}",
    "SOWA_CONFIG_DIR": "{{ (sowa_profile_path | default('/sowa/profile_storage/custom/')) + (PROFILE_NAME | default('undefined_profile_name') |lower) +'/' }}",
    "group": "{{ group_sowa | default('vm_sowa') }}",
    "plugin_mode": "{{ plugin_mode | default(false) | bool }}",
    "ignore_diff_profile": "{{ ignore_diff_profile | default(false) | bool }}",
    "APPLY_RELOAD_STATUS_ERROR_FILE": "{{ sowa_home_path | default('/home/sowacfgdpl/') }}{{ PROFILE_NAME | default('undefined_profile_name') |lower }}_reload_apply.error",
    "APPLY_RESTART_STATUS_ERROR_FILE": "{{ sowa_home_path | default('/home/sowacfgdpl/') }}{{ PROFILE_NAME | default('undefined_profile_name') |lower }}_restart_apply.error",
    "CONF_STATUS_ERROR_FILE": "{{ sowa_home_path | default('/home/sowacfgdpl/') }}{{ PROFILE_NAME | default('undefined_profile_name') |lower }}_config.error"
  }
}
```

- `PROFILE_NAME` — имя профиля, имя ZIP-архива с профилем.
- `SOWA_HOME` — рабочая директория на хосте Platform V SOWA. По умолчанию `/home/sowacfgdpl/`, переопределив
  параметр `sowa_home_path` (можно задать собственное значение).
- `SOWA_CONFIG_DIR` — директория хранения ресурсов на хосте Platform V SOWA. Состоит из двух частей с пути по умолчанию '
  /sowa/profile_storage/custom/', переопределяемого параметром `sowa_profile_path` (можно задать собственное значение),
  и имени профиля в нижнем регистре.
- `group` — Ansible-группа хостов Platform V SOWA. Можно переопределить для конкретной подсистемы задав
  параметр. `group_sowa`, например в файле distrib.yaml или custom_property.conf.yml. По умолчанию `vm_sowa`.
- `plugin_mode` — если профиль использует плагины то необходимо задать значение true. При применении профиля будет
  использоваться команда `sowa-config --restart`.
- `ignore_diff_profile` — отключение механизма сравнения профиля из дистрибутива и примененного на Platform V SOWA.
- `APPLY_RELOAD_STATUS_ERROR_FILE`,`APPLY_RESTART_STATUS_ERROR_FILE`,`APPLY_RESTART_STATUS_ERROR_FILE` — системные
  переменные формируют путь до артефакта в случае неуспеха исполнения скрипта применения.

#### Точка расширение SOWA_PROFILE_DEPLOY. Режим dryrun

Сценарий:

* Доставка профиля и файла list_value на хост Platform V SOWA.
* Проверка хоста на блокировку параллельным процессом развертывания.
    * Run-сценарий формирует файл .lock. Если файл присутствует операция прервется
    * `"[ -f \"$SOWA_HOME\"\"$PROFILE_NAME\".lock ] && echo 'Ошибка выполнения dryRun, хост заблокирован' && exit 1 "`
* Формирования окружения профиля.
    * `"unzip -qo $PROFILE_NAME.zip -d $PROFILE_NAME"`
    * `"cp -ru ./$PROFILE_NAME/*  $SOWA_CONFIG_DIR"`
* Формирования сертификатов (опционально).
* Запуск `sowa-config --config` с параметром `--test-config`, валидация профиля без применения.

В скрипте присутствует автосоздание профиля для холодных запусков:

```bash
export add_new_profile=\"false\
trap \"[[ \"\\$add_new_profile\" == \"true\" ]] && sowa-config --del-profile $PROFILE_NAME --clean --quiet \" EXIT ERR SIGTERM SIGINT
  
# проверяем директорию   $SOWA_CONFIG_DIR - /sowa/profile_storage/custom/<profile_name>
if [ -d \"$SOWA_CONFIG_DIR\" ]; then
   echo \"Директория $SOWA_CONFIG_DIR найдена , $PROFILE_NAME Найден.\" 
else
   # Если директории нет создаем профиль, выставляем флаг add_new_profile
   sowa-config --add-profile $PROFILE_NAME
   add_new_profile=\"true\"
fi

# после окончания проверок удаляем профиль если флаг  $add_new_profile\" == \"true\". 

```

#### Точка расширения SOWA_PROFILE_DEPLOY. Режим run

Выполнится весь сценарий dryrun.
Сценарий:

* Доставка профиля и файла list_value на хост Platform V SOWA.
* Проверка хоста на блокировку параллельным процессом развертывания.
    * `[ -f \"$SOWA_HOME\"\"$PROFILE_NAME\".lock ] && echo 'Ошибка применения профиля, хост заблокирован' > /dev/stderr && exit 1 `
    * `[ ! -f \"$SOWA_HOME\"\"$PROFILE_NAME\".lock ] && echo 'Хост доступен для применения профиля' && touch \"$SOWA_HOME\"\"$PROFILE_NAME\".lock`
    * Если файл .lock существует выполнение, прерывается, если файл не существует он будет создан и выполнение
      продолжится.
* Формирования окружения профиля.
    * `"unzip -qo $PROFILE_NAME.zip -d $PROFILE_NAME"`
    * `"cp -ru ./$PROFILE_NAME/*  $SOWA_CONFIG_DIR"`
* Формирования сертификатов (опционально).
* Запуск` sowa-config --config`, формирования конфигурации профиля.
    * `sowa-config --config $PROFILE_NAME.yml -e $SOWA_HOME/\"$PROFILE_NAME\"_list_value.yml --quiet || (touch $CONF_STATUS_ERROR_FILE && exit 1 )`
    * В случае неуспеха формируется артефакт CONF_STATUS_ERROR_FILE, выполнение прерывается.
    * Применения профиля `sowa-config --reload / --restart / --run.`
        * Сценарий учитывает различные состояния профиля:
        * холодный старт, когда профиль еще не создан на Platform V SOWA
        * присутствует и запущен применения методом reload/restart
        * присутствует, но не запущен
        * ```bash

                    if [[ \"$add_new_profile\" == \"true\" ]]; then
                    # В режиме создания профиля запуск на холодную, в случае ошибки запуска профиля он удалится. Нет смысла его оставлять сломанным. 
                      sowa-config --run $PROFILE_NAME --quiet || sowa-config --del-profile $PROFILE_NAME --clean --quiet
                    else
                      # Если выбран  plugin_mode, то будет выполнена команда --restart 
                      # Если на момент применения профиль был остановлен то при выполнении --restart будет ошибка, которая будет обработана и выполнена команда run 
                      if [[ \"$plugin_mode\" == \"true\" ]]; then
                        echo 'plugin_mode on;  Применения профиля методом: restart'
                        sowa-config --restart $PROFILE_NAME --quiet || sowa-config --run $PROFILE_NAME --quiet || touch $APPLY_RESTART_STATUS_ERROR_FILE 
                      else
                        echo 'plugin_mode off. Применения профиля методом:  reload' 
                      # Если на момент применения профиль был остановлен то при выполнении --reload будет ошибка, которая будет обработана и выполнена команда run 
                        sowa-config --reload  $PROFILE_NAME --quiet || sowa-config --run $PROFILE_NAME --quiet || touch $APPLY_RELOAD_STATUS_ERROR_FILE 
                      fi
                    fi


                    if [[ -f $APPLY_RESTART_STATUS_ERROR_FILE || -f $APPLY_RELOAD_STATUS_ERROR_FILE ]]; then
                      echo \"Ошибка применение профиля $PROFILE_NAME\"  > /dev/stderr 
                      exit 1
                    else
                      # удаления lock файл в случае успеха выполенния reload/restart/run 
                      rm -f \"$SOWA_HOME\"\"$PROFILE_NAME\".lock
                      sowa-config --status $PROFILE_NAME
                      sha256sum \"$PROFILE_NAME\"_list_value.yml > \"$PROFILE_NAME\"_list_value.yml.sha256
                      sha256sum \"$PROFILE_NAME\".zip > \"$PROFILE_NAME\".zip.sha256 
                    fi

        ```

В данном режиме есть механизм фиксации успешной конфигурации профиля на хосте в виде хеш-суммы.

```bash
sha256sum \"$PROFILE_NAME\"_list_value.yml > \"$PROFILE_NAME\"_list_value.yml.sha256
sha256sum \"$PROFILE_NAME\".zip > \"$PROFILE_NAME\".zip.sha256 
```

Фиксация происходит после успешного применения профиля и сохраняться в виде двух файлов на хосте sowa c расширением
.sha256.

Данный механизм позволяет оптимизировать этап обновления профиля, используя механизм сравнения профиля в дистрибутиве и
на среде исполнения.
В точке расширения эта проверка реализована набором условий:

```bash 

if [[ \"$ignore_diff_profile\" == \"True\" ]] || [ ! -f \"$PROFILE_NAME\"_list_value.yml.sha256 ] || [ ! -f \"$PROFILE_NAME\".zip.sha256 ] || ([ -f \"$PROFILE_NAME\".zip.sha256  ] && !(echo \"$(cat \"$PROFILE_NAME\".zip.sha256 )\" | sha256sum --check --quiet)) || ([ -f \"$PROFILE_NAME\"_list_value.yml.sha256 ] && !(echo \"$(cat \"$PROFILE_NAME\"_list_value.yml.sha256)\" | sha256sum --check --quiet)) ; then
*** <code> ** 
fi
```

Если задан параметр `ignore_diff_profile`, то применение профиля будет выполнено всегда, игнорируя файлы фиксации.
Если нет хоть одного файла фиксации, то применение профиля будет выполнено.
Если SHA ZIP-архива профиля или конфигурационного файла не совпадает с SHA фиксации, то применение профиля будет
выполнено.

#### Точка расширения SOWA_PROFILE_DEPLOY. Режим instant-rollback

Режим автоматически откатывает состояние Platform V SOWA в следующих случаях:

* при возникновении ошибки конфигурации профиля;
* при возникновении ошибки применения профиля.

:::{important}
Если сценарий run не дошел до внесения изменений в Platform V SOWA, то откат не требуется.
:::

Сценарий:

* проверяются маркеры падения
    * `$CONF_STATUS_ERROR_FILE, $APPLY_RESTART_STATUS_ERROR_FILE, $APPLY_RELOAD_STATUS_ERROR_FIL`;
* если маркер обнаружен, выполняется сценарий отката.

:::{important}
BackUp профиля формируется при каждом успешном выполнении конфигурации.
:::

```bash
   

   if [[ -f $CONF_STATUS_ERROR_FILE ]]; then
      # Произошла ошибка конфигурации профиль запущен 
      # Откатываем конфигурации на последнею  успешную : --number 1 
      sowa-config --recovery $PROFILE_NAME profile --number 1 --quiet || (sowa-config --stop $PROFILE_NAME --quiet && sowa-config --recovery $PROFILE_NAME profile --number 1 --quiet 
      sowa-config --reload $PROFILE_NAME --quiet || sowa-config --run $PROFILE_NAME --quiet || echo 'Ошибка восстановления конфигурации профиля, на этапе запуск профиля' > /dev/stderr && exit 1 

    elif [[ -f $APPLY_RELOAD_STATUS_ERROR_FILE ]]; then
      # Конфигурация прошла успешна создался новый backup конфигурации 
      # Во время применения конфигурации методом --reload произошла ошибка
      # откатываем профиль на 2 backup так в последний добавлена конфигурация которая не применилась  --number 2
      sowa-config --recovery $PROFILE_NAME profile --number 2 --quiet || (sowa-config --stop $PROFILE_NAME --quiet && sowa-config --recovery $PROFILE_NAME profile --number 2 --quiet)
      # применяем восстановленную конфигурацию 
      sowa-config --reload $PROFILE_NAME --quiet || sowa-config --run $PROFILE_NAME --quiet || echo 'Ошибка восстановления профиля' > /dev/stderr && exit 1  
    elif [[ -f $APPLY_RESTART_STATUS_ERROR_FILE ]]; then
      # Конфигурация прошла успешна создался новый backup конфигурации 
      # Во время применения конфигурации методом --restart произошла ошибка
      # откатываем профиль на 2 backup так в последний добавлена конфигурация которая не применилась  --number 2
      sowa-config --recovery $PROFILE_NAME profile --number 2 --quiet || (sowa-config --stop $PROFILE_NAME --quiet && sowa-config --recovery $PROFILE_NAME profile --number 2 --quiet)
       # применяем восстановленную конфигурацию 
      sowa-config --restart $PROFILE_NAME --quiet || sowa-config --run $PROFILE_NAME --quiet || echo 'Ошибка восстановления профиля' > /dev/stderr && exit 1  
    else
      echo "Шаг отката: $PROFILE_NAME пропущен условия не выполнено"
    fi
```

:::{important}
После отката исполнение сценария развертывания DOT прерывается.
:::

### Конфигурирование профиля Platform V SOWA из дистрибутива с несколькими профилями

Текущий пример направлен продемонстрировать как можно усложнить предыдущий пример, но расширить функционал.

Для каждого профиля создать отдельную:

+ ZIP-архив с ресурсами и файлом конфигурации профиля
+ стендозависимые файлы конфигураций Platform V SOWA list_value.yml или именной для профиля `<profile>_list_value.yml`
  в директорию в /package/conf/templates/sowa:  
  ![Пример дистрибутива с профилями Platform V SOWA](../resources/ext_point_sowa_dist.png)

### Модификация модуля (точки расширения) SOWA_PROFILE_DEPLOY для развертывания нескольких профилей

Модификация точки:

* параметр `PROFILE_NAME` необходимо заменить на `PROFILE_NAME_LIST` и передать в нем список профилей;
* параметр `SOWA_CONFIG_DIR` не формировать точечно на профиль, обобщить и обновлять во время исполнения.

Пример модификации: [pipeline_extensions.yaml](../resources/pipeline_extensions_mode.yaml).

В данной точке реализован перебор профиля на хосте
`"for PROFILE_NAME in $PROFILE_NAME_LIST"`.

Параметр `PROFILE_NAME_LIST` может быть определенной переменной `PROFILE_NAME_LIST` или переменной `PROFILE_NAME` для
поддержки дистрибутивов с одним профилем.

Данная точка приведена как пример, чтобы показать как легко можно изменить точку расширения под свои потребности и
привнести более гибкую функциональность.  

### Модификация модуля (точки расширения) `SOWA_PROFILE_DEPLOY` для управления списками развертывания через интерфейс Jenkins

#### Назначение точки расширения

Точка расширения `SOWA_PROFILE_DEPLOY` позволяет динамически управлять списками профилей и групп хостов для развертывания SOWA через пользовательский интерфейс Jenkins. Значения, выбранные в интерфейсе, передаются в конвейер как переменные окружения.

#### Передаваемые параметры

- `PROFILE_NAME_LIST` — определяется значением параметра `SOWA_PROFILE_SELECT`.
- `group` — определяется значением параметра `SOWA_GROUP_SELECT`.

#### Пример конфигурации

Пример модификации:

````{dropdown} [pipeline_extensions.yaml](../resources/pipeline_extensions_mode_ui.yaml)
:class: example

```{literalinclude} ../resources/pipeline_extensions_mode_ui.yaml
:language: yaml
```
````

#### Подключение точки расширения

Для активации точки расширения `SOWA_DEPLOY` добавьте ее в файл `environment.json`:

```json
{
  "pipeline_extensions": {
  /* ... */
    "SOWA_DEPLOY": {
      "$ref": "includes/pipeline_extensions_mode_ui.yaml",
      "enable": true,
      "description": "Точка расширения для развертывания профиля SOWA",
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

```{important}
Имя `SOWA_DEPLOY` используется как фильтр для отображения соответствующих элементов управления в интерфейсе Jenkins.
```

### Настройка пользовательского интерфейса Jenkins

Для добавления элементов управления в интерфейс Jenkins:

1. Создайте файл `jenkins_ui_deploy.yml` в корневой директории репозитория.
2. В созданном файле определите пользовательские параметры `SOWA_PROFILE_SELECT` и `SOWA_GROUP_SELECT`.

#### Пример содержимого `jenkins_ui_deploy.yml`

```yaml
    - name: "SOWA_PROFILE_SELECT"
      class: "DynamicReferenceParameter"
      script: |
        if (PARAMS.split(',').contains('SOWA_DEPLOY')){
            def selected = false
            def sowa_profile= ['temp', 'profile_1', 'profile_2']

                def html = """
                    <html>
                        <head>
                            <meta charset="windows-1251">
                        </head>
                        <body>
                            <div>
                                <p style="display: inline-block;">
                                    <select multiple id="version" name="value">
                            """
                sowa_profile.each { c ->
                  if (selected) {
                      html += """<option value='${c}'>${c}</option>"""
                  } else {
                      html += """<option value='${c}' selected>${c}</option>"""
                      selected = true
                  }
                }


                html += """         </select>
                                </p>
                            </div>
                        </body>
                    </html>
                """
                return html


        } else {
          return "Stage SOWA_DEPLOY не выбран"
        }

      description: 'Выберите профиль для этапа SOWA_DEPLOY:'
      referencedParameters: 'PARAMS'
      error: "return ''"

    - name: "SOWA_GROUP_SELECT"
      class: "DynamicReferenceParameter"
      script: |
        {%- set configListChoice = (envRepoConfPrefixList.keys() | list | reject('equalto', 'config_dir_plug') | list) -%}

        {%- set subsystems = [] -%}
        {%- for subsystem_item in subsystem_list.values() | list  -%}
           {%- for item in subsystem_item.keys()|list -%}
              {{- subsystems.append(item) -}}
            {%- endfor -%}
        {%- endfor -%}
        def sowa_map = [
          {% for block in configListChoice %}
            "{{ block }}" : [
              {% for subsystem in subsystems | unique %}
                 "{{subsystem}}" : {{ ((groups |dict2items| selectattr('key', 'match', '^SOWA_'+block+'_'+subsystem+'_.*$') | list | items2dict('key', 'value') | default({})).values() | map('join', ',') | join(',')).split(',')  | select() | list | default([]) }} ,
              {% endfor %}
            ],
          {% endfor %}
        ]      

        if (PARAMS.split(',').contains('SOWA_DEPLOY')){
            def selected = false
            def sowa_hosts=sowa_map.get(CONFIG_DIR).get(SUBSYSTEM)
            if (sowa_hosts.size() == 0) {
               return "Нет хостов для выбранного профиля"
            } 

            if (sowa_hosts.size() == 1 && sowa_hosts[0] == '')  {
               return "Нет хостов для выбранного профиля"
            } 

                def html = """
                    <html>
                        <head>
                            <meta charset="windows-1251">
                        </head>
                        <body>
                            <div>
                                <p style="display: inline-block;">
                                    <select multiple id="version" name="value">
                            """
                sowa_hosts.each { c ->
                  if (selected) {
                      html += """<option value='${c}'>${c}</option>"""
                  } else {
                      html += """<option value='${c}' selected>${c}</option>"""
                      selected = true
                  }
                }


                html += """         </select>
                                </p>
                            </div>
                        </body>
                    </html>
                """
                return html


        } else {
          return "Stage SOWA_DEPLOY не выбран"
        }

      description: 'Выберите группы хостов для этапа SOWA_DEPLOY:'
      referencedParameters: 'PARAMS,CONFIG_DIR,SUBSYSTEM'
      error: "return ''"
```

```{admonition}
Подробнее о создании пользовательских полей см. в разделе [Расширение интерфейса пользовательскими полями](../cdje-custom-fields.md).
```

### Детали реализации

#### Список профилей

Список профилей задается статически в скрипте параметра `SOWA_PROFILE_SELECT`:

```
def sowa_profile= ['temp', 'profile_1', 'profile_2']
```

При необходимости список может быть сгенерирован динамически на основе данных из внешних источников (например, инвентаря).

#### Формирование списка хостов

Список хостов формируется на основе анализа файла `globalInventory`. Поиск выполняется по группам, соответствующим шаблону:

```
'^SOWA_'+block+'_'+subsystem+'_.*$'
```

Где:
- `block` — имя конфигурационного блока (например, `core/b2`).
- `subsystem` — имя подсистемы (например, `DEVOPS_TEST_3`).

#### Требования к именованию групп

- Имена групп SOWA должны быть **уникальными** в пределах всех блоков.
- Группа должна соответствовать регулярному выражению: `^SOWA_<block>_<subsystem>_.+$`.

#### Пример объявления группы в `globalInventory`

Пример группы для блока `core/b2` и имени приложения `DEVOPS_TEST_3`: 

```ini
[SOWA_core/b2_DEVOPS_TEST_3]
sowa_32 ansible_host=< IP_ADDRESS > ansible_user="{{ sowa_ssh_cred_username }}" ansible_ssh_private_key_file="{{ sowa_ssh_cred }}"
sowa_33 ansible_host=< IP_ADDRESS > ansible_user="{{ sowa_ssh_cred_username }}" ansible_ssh_private_key_file="{{ sowa_ssh_cred }}"
```

### Принцип работы

1. Пользователь выбирает этап `SOWA_DEPLOY` в интерфейсе Jenkins.
2. Активируются поля `SOWA_PROFILE_SELECT` и `SOWA_GROUP_SELECT`.
3. На основе выбранных значений формируются переменные:
    - `PROFILE_NAME_LIST` — список выбранных профилей;
    - `group` — группа хостов для развертывания.
4. Эти переменные доступны в Ansible-сценариях через `lookup('env', 'VAR_NAME')`.

```{important}
Переменные становятся доступны только после реконфигурации.
```

### Рекомендации

- Для динамического формирования списков используйте Ansible-шаблоны в `script`-блоке.
- Обеспечьте уникальность имен групп SOWA для избежания конфликтов.
- Проверяйте корректность путей к `globalInventory` и наличие соответствующих блоков.
