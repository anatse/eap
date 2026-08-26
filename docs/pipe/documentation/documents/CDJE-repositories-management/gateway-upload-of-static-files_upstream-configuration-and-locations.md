# Загрузка статических файлов на шлюз и конфигурирование upstreams 

## Загрузка статистических файлов и настройки маршрутизации на шлюз

Для загрузки статистических файлов и настройки маршрутизации на шлюз
необходимо:

1.  Разместить статистические файлы в каталоге package/pl/*\<директория
    с файлами\>*

2.  Выполнить настройки в conf/distrib.yml

3.  Структура репозитория для стабильной версии приложения

4.  Выполнить настройки в *custom_property.conf.yml*

### 1. Разместить статистические файлы в каталоге package/pl/\<директория с файлами\>, например:

```yaml
├── package
│ ├── pl
│ │ └── ufs-security-ui-standalone.zip
│ │ ├── ufs-security-ui.zip
```

### 2. Выполнить настройки в conf/distrib.yml

```yaml+jinja
# Список архивов для установки на nginx сервер
nginx_files:
  - { file: 'ui-pipvip-release*.zip', dest: '{{nginx_home_path}}/pipvip' }
 
# Пример заполнения конфига, если размещение файлов отличается на разных средах
nginx_files_abc:
  - { file: 'fp-app1.zip', dest: '{{ nginx_home_path }}/fp/fp-app1' }
  - { file: 'fp-app3.zip', dest: '{{ nginx_home_path }}/fp/fp-app3' }
 
nginx_files_xyz:
  - { file: 'fp-app2.zip', dest: '{{ nginx_home_path }}/fp/fp-app2' }
 
nginx_files_dev:
  - { file: 'fp-app1.zip', dest: '{{ nginx_home_path }}/fp/fp-app1' }
  - { file: 'fp-app3.zip', dest: '{{ nginx_home_path }}/fp/fp-app3' }
 
nginx_files: "{{ nginx_files_dev if 'dev' in inventory_dir else nginx_files_abc if 'ift' in inventory_dir and domain=='abc' else nginx_files_xyz if 'ift' in inventory_dir and domain=='xyz' else nginx_files_abc if 'psi' in inventory_dir and domain=='abc' else nginx_files_xyz if 'psi' in inventory_dir and domain=='xyz' else nginx_files_abc if 'prom' in inventory_dir and domain=='abc' else nginx_files_xyz if 'prom' in inventory_dir and domain=='xyz' }}"
 
# Пример заполнения конфига, если в альфе необходим деплой на nginx-iag, а в сигме не nginx
nginx_iag_mode: "{{ 'false' if domain=='xyz' else 'true' }}"
nginx_deploy_policy: "{{ 'normal' if domain=='xyz' else 'extended' }}"
 
# Пример заполнения конфига, если в альфе есть PL-часть, а в сигме не нет:
nginx_files_xyz: []
nginx_files_abc:   
  - { file: 'fp-app1.zip', dest: '{{ nginx_home_path }}/fp/fp-app1' }
 
nginx_files_dev:   
  - { file: 'fp-app1.zip', dest: '{{ nginx_home_path }}/fp/fp-app1' }
 
nginx_files: "{{ nginx_files_dev if 'dev' in inventory_dir else nginx_files_abc if 'ift' in inventory_dir and domain=='abc' else nginx_files_xyz if 'ift' in inventory_dir and domain=='xyz' else nginx_files_abc if 'psi' in inventory_dir and domain=='abc' else nginx_files_xyz if 'psi' in inventory_dir and domain=='xyz' else nginx_files_abc if 'prom' in inventory_dir and domain=='abc' else nginx_files_xyz if 'prom' in inventory_dir and domain=='xyz' }}"
 
# Имя каталогов на сервере nginx, содержащих location.conf и upstream.conf
conf_name: "pipvip"
 
# Специфичные пути:
nginx_default_root_path: "/u01/nginx"
```

### 3. Структура репозитория для стабильной версии приложения:

```yaml
├─ conf
│   ├─ locations.conf.j2
│   ├─ inventory
│   │   ├─ inventory
│   │   ├─ upstreams.conf.j2
│   └─ version.conf
└─ README.md
```

При копировании **locations.conf.j2/upstreams.conf.j2** будут шаблонизированы и скопированы на сервер как `\<fp_name\>.conf` в соответствующие директории,

где `fp_name` — название приложения из **subsystems.json**.

> При использовании примеров j2 файлов рекомендуется удалять комментарии, так как их наличие может приводить к сбоям в процессе сборки.
> 
> Проверьте корректность структуры JSON: убедитесь, что количество открывающихся и закрывающихся скобок совпадает, чтобы избежать ошибок.

## 2. Как шаблонизировать конфигурационный файлы (статика и маршрутизация)

### 2.1. Параметризация пути сервера в статике

Параметрами при развертывании статики сервера на nginx ui можно
управлять с использованием js-скрипта:

1.  В дистрибутиве:

    1.  Необходимо создать
        файл [***custom_property.conf.yml***](../CDJE-deployment/CDJE-any_apps/vm-configuration.md#настройка-репозитория-приложения) (файл
        должен располагаться в папке **package\\conf**);

    2.  В
        файле [***distrib.yml***](../CDJE-developers-config-files/config-files-distrib.md) следует
        указать путь к файлу, инициализирующимся js-скриптом:

|                                   |
|-----------------------------------|
| config_js_path: “build/config.js” |

1.  После чего, в файле в ***custom_property.conf.yml*** укажите:

|                                          |
|------------------------------------------|
| some_xxxx_URL: "https:/some_xxxx_url/\~" |

1.  Затем, в файле скрипта ***config.js ***нужно будет указать:

|                                          |
|------------------------------------------|
| some_js_variable = '\{\{ some_xxxx_URL \}\}’ |

После чего, для настройки, можно будет использовать переменную, заданную
в js-скриптах.

Как ссылаться на параметры и источники параметров описано в [инструкции](../CDJE-config-files-handling/templatizing.md), раздел "Ссылка на параметры и источники параметров".

## 3. Как настроить на среде конфигурационные файлы для NGINX

В данном разделе описывается как настроить конфигурационные файлы и
загрузить статику для nginx.

**Пререквизиты:**

1.  Выполнить пререквизиты для развертывания nginx

2.  Выполнена первичная настройка job deploy

3.  В common-репозитории в файле subsystems.json настроена используемая подсистема

**Для настройки конфигурационных файлов и загрузки статики для nginx
необходимо:**

1.  В common-репозитории среды в файле environment.json настроить
    отображение флагов в UI Deploy job

2.  В common.conf.yml каждого блока заполнены необходимые параметры и
    значения

3.  Добавить в файл inventory секции для новых серверов

### 1. В common-репозитории среды в файле environment.json настроить отображение флагов в UI Deploy job

Основной конфигурационный файл Deploy job. Располагается в
common-репозитории каждой среды и служит для включения/ выключения
различных функциональных возможностей пайплайна DOT и настройки
параметров.

**Для загрузки статических файлов на шлюз и настроить маршрутизацию по
потребителям необходимо запустить следующие сценарии (playbook):**
```json
"playbooks_fpi": {
  "NGINX_DEPLOY": {
    "id": 2, // id -- порядковый номер в списке сценариев (playbook) в меню pipeline
    "description": ""
  }
```

### 2. В common.conf.yml каждого блока заполнены необходимые параметры и значения

Справочник для стенда (для каждого блока свой):
```yaml
### NGINX ###
# Пользователь nginx #
nginx_user: "{{ NGINX_SSH_USER }}"
 
## Пути к дирикториям nginx ##
# Путь к каталогу с locations и upstreams
nginx_path: "/etc/nginx/conf.d"
# Путь к каталогу, где находятся основные файлы конфигурации Nginx
nginx_root_path: "/etc/nginx"
# Путь к статике #
nginx_home_path: "/opt/nginx-iag"
# Путь к логам #
nginx_logs_path: "opt/nginx-iag/nginx_logs"
# Названия каталогов конфигурационных файлов #
locations_dir: "locations"
upstreams_dir: "upstreams"
# Точка монтирования (каталог на уровне файловой системы) удаленного каталога NAS АС ТФС сегмента сети XYZ к КТС АС (сегмента сети XYZ),
# на которой развернут сервер приложений, работающий с данным ресурсом (на ИФТ - это /opt/UFS_TFS, а на ПСИ/ПРОМ - это /ufe_mount/UFSPRIV_TFS)
nginx_dmz_tfs_mount_path: "/opt/"
 
 
# Команды управления сервисом nginx #
nginx_configtest_command: "/etc/init.d/nginx configtest"
nginx_reload_command: "/etc/init.d/nginx reload"
nginx_stop_command: "sudo /etc/init.d/nginx stop"
nginx_start_command: "sudo /etc/init.d/nginx start"
# Переменная для включения использования systemd rhel7 (по default должно быть False) #
nginx_check_os_version: false
 
# Дополнительный бэкап конфигурационных файлов приложения nginx (отключено) #
#backup_confs_dir: "backup"
#backup_nginx_on: false
 
## Настройки проксирования/SSL nginx ##
# Ключ использования proxy_pass в locations nginx (по default должно быть True) #
proxy_pass_enabled: true
 
# Сертификаты удостоверяющего центра #
proxy_ssl_trusted_certificate_path: "/opt/nginx/ssl/CA.pem"
# Клиентский сертификат #
proxy_ssl_certificate_path: "/opt/nginx/ssl/cert.crt"
# Ключ от клиентского сертификата #
proxy_ssl_certificate_key_path: "/opt/nginx/ssl/cert.key"
# Проверка серверного сертификата on/off #
ssl_verify: "on"
 
proxy_ssl_name_host: "host"
proxy_ssl_server_name_enabled: "on"
 
### Параметры серверов NLB ###
# -------------------------------------------------------------------------------------------------
nlb_ii: "nlb.test.com"
nlb_mm: "nlb.test.com"
 
# адрес балансировщика ii без протокола и порта
nlb_ii_host: "{{ undefined_property__nlb_ii_host }}"
# -------------------------------------------------------------------------------------------------
 
### NGINX IAG ###
# Пользователь nginx #
nginx_iag_user: "{{ NGINX_IAG_SSH_USER }}"
 
## Пути к дирикториям nginx ##
# Путь к каталогу NGINX IAG#
nginx_iag_path: "/opt/nginx-iag"
# Путь к конфигурационным файлам #
nginx_iag_conf_path: "{{ nginx_iag_path }}/conf"
# Путь к статике #
nginx_iag_home_path: "{{ nginx_iag_path }}/static"
# Путь к логам #
nginx_iag_logs_path: "{{ nginx_iag_path }}/logs"
# Путь к каталогу с бэкапом конфигурационных файлов #
nginx_iag_backup_path: "{{ nginx_iag_path }}/backup"
# Коэффициент коррекции при расчете квот
nginx_iag_k_correction: 2.1
 
# Команды управления сервисом NGINX IAG#
nginx_iag_configtest_command: "{{ nginx_iag_path }}/test.sh"
#nginx_iag_configtest_command: " /opt/nginx-iag/sbin/nginx -t -p /opt/nginx-iag -c /opt/nginx-iag/conf/nginx.conf"
nginx_iag_reload_command: "{{ nginx_iag_path }}/reload.sh"
#nginx_iag_reload_command: " /opt/nginx-iag/sbin/nginx -s reload -p /opt/nginx-iag -c /opt/nginx-iag/conf/nginx.conf"
 
# Расположение lock-файла при выполении роли nginx-iag-deploy
nginx_iag_lock_file_path: "/tmp/nginx_lock_file.lock"
# Тайм-аут ожидания lock-файла, при одновременном запуске роли nginx-iag-deploy
nginx_iag_timeout_lock_file: 600
# -------------------------------------------------------------------------------------------------
# TLS настройки используемые в шаблонах приложения для nginx-iag
nginx_iag_upstream_http_port: 80
nginx_iag_upstream_https_port: 9443
```

### 3. Добавить в файл inventory секции для новых серверов

**[nginx]**
И соответствующие секции с указаниями бэкендов для них. Сверить имена
данных секций можно в дистрибутиве, они должны соответствовать тем
группам, которые указал разработчик.

**[nginx_was]**
В них достаточно указать только хосты узлов (nodes) WAS.
```ini
[nginx]
  
[nginx_was]
<host> ansible_host=xxx.xxx.xxx.xxx ansible_user="{{ NODE_SSH_USER }}" ansible_ssh_pass="{{ NODE_SSH_PASS }}" profile_name="AppSrv01"
  
[nginx_ext:children]
nginx
 
[hosts:children]
local
nginx_ext
nginx_was
  
[secure:children]
local
nginx_ext
nginx_was
```
