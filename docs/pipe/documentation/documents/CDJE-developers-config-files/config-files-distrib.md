# Формат заполнения distrib.yml

## Оглавление
- [Формат заполнения distrib.yml](#формат-заполнения-distribyml)
  - [Оглавление](#оглавление)
  - [Настраиваемые параметры](#настраиваемые-параметры)
  - [Параметры развертывания EAR-приложений на сервера приложений](#параметры-развертывания-ear-приложений-на-сервера-приложений)
    - [Переопределение параметров в custom\_property.yml](#переопределение-параметров-в-custom_propertyyml)
  - [Параметры eXtreme Scale](#параметры-extreme-scale)
  - [Параметры скриптов БД](#параметры-скриптов-бд)
    - [Передача переменных из passwords.conf или \_globalJDBC.conf в скрипты БД](#передача-переменных-из-passwordsconf-или-_globaljdbcconf-в-скрипты-бд)
    - [Особенности при использовании Postgre DB](#особенности-при-использовании-postgre-db)
    - [Передача пользовательских переменных в скрипты БД](#передача-пользовательских-переменных-в-скрипты-бд)
    - [Переключение набора скриптов БД через custom\_property.conf.yml в зависимости от сегмента](#переключение-набора-скриптов-бд-через-custom_propertyconfyml-в-зависимости-от-сегмента)
    - [Загрузка статических файлов на шлюз](#загрузка-статических-файлов-на-шлюз)
  - [Разделение конфигурации по доменам](#разделение-конфигурации-по-доменам)
    - [Расширенные дымовые тесты](#расширенные-дымовые-тесты)
    - [Настройка маршрутизации по потребителям](#настройка-маршрутизации-по-потребителям)
      - [Установка маркеров на ММВ, если в дистрибутиве нет настроек для PL-части](#установка-маркеров-на-ммв-если-в-дистрибутиве-нет-настроек-для-pl-части)
    - [Конфигурационные файлы компонента AutoInstaller (AENG)](#конфигурационные-файлы-компонента-autoinstaller-aeng)

## Настраиваемые параметры

В файле distrib.yml описываются параметры развертывания приложений.

При развертывании на OpenShift файл необходимо дополнительно править по инструкции работы с OpenShift.

Описание параметров _**distrib.yml**_:

| Параметр             | Тип параметра  | Описание                                                                                                                                                                                                                                                                            |
| -------------------- | -------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `smokeTest`          | Необязательный | Включить/отключить дымовые (smoke) тесты для приложения. По умолчанию `true`.                                                                                                                                                                                                       |
| `smoke_timeout`      | Необязательный | Тайм-аут для повторного запуска smoke-тестов. По умолчанию используется значение 300 сек.                                                                                                                                                                                           |
| `scopeName`	         | Необязательный | Имя кластера для развертывания. Используется только для DEV-среды на этапе CI.                                                                                                                                                                                                      |
| `playbooks_default`  | Необязательный | Списки сценариев по умолчанию.                                                                                                                                                                                                                                                      |
| `nginx_spf`          | Необязательный | Развертывание файлов Sender Policy Framework (структура политики отправителя) в режиме nginx даже при включенном `nginx_iag_mode: true`.                                                                                                                                            |
| `localSubDir`        | Обязательный   | Путь к каталогу с приложениями.                                                                                                                                                                                                                                                     |
| `json_params`        | Необязательный | Список JSON-файлов с параметрами сервисов для импорта.                                                                                                                                                                                                                              |
| `fileName`           | Обязательный   | Имя приложения.                                                                                                                                                                                                                                                                     |
| `deploy_group`       | Необязательный | Имя группы серверов Deployment Manager (`dmgr`) в файле **inventory**, куда необходимо перенести приложение. <br> Название группы должно начинаться с `dmgr` и не содержать: пробелы, `-` , `=`. <br> Если параметр не указан, будет использоваться значение по умолчанию (`dmgr`). |
| `contextRoot`        | Необязательный | Путь к `contextRoot` приложения, который используется при работе smoke-тестов.                                                                                                                                                                                                      |
| `config_fp_name`     | Необязательный | Название приложения в файле конфигурации AENG. <br> Если параметр не указан, будет использоваться значение по умолчанию (`fpi_name`). <br> **Для развертывания в OpenShift параметр становится обязательным!**.                                                                     |
| `command`            | Необязательный | Команда AENG, которую необходимо запустить для данного приложения. <br> Например, 'command:u!' удалит приложение с кластера.                                                                                                                                                        | 
| `additional_folders` | Необязательный | Установка путей до директорий создаваемых на узлах (nodes). Для приложений, использующих дополнительные временные папки.                                                                                                                                                            |


## Параметры развертывания EAR-приложений на сервера приложений

Для каждого приложения описываются параметры:

| Параметр         | Тип параметра  | Описание                                                                                                                                                                                                        |
| ---------------- | -------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `command`        | Необязательный | Команда AENG, которую необходимо запустить для данного приложения. <br> Например, `command:u!` удалит приложение с кластера.                                                                                    |
| `config_fp_name` | Необязательный | Название приложения в файле конфигурации AENG. <br> Если параметр не указан, будет использоваться значение по умолчанию (`fpi_name`). <br> **Для развертывания в OpenShift параметр становится обязательным!**. |
| `contextRoot`    | Необязательный | Путь к `contextRoot` приложения, который используется при работе smoke-тестов.                                                                                                                                  |
| `deploy_group`   | Необязательный | Имя группы серверов `dmgr` в файле **inventory**, куда необходимо выполнить развертывание приложение. <br> Если параметр не указан, будет использоваться значение по умолчанию (`dmgr`).                        |
| `fileName`       | Обязательный   | Имя приложения.                                                                                                                                                                                                 |
| `localSubDir`    | Обязательный   | Путь к каталогу с приложениями.                                                                                                                                                                                 | 
| `scopeName`      | Необязательный | Имя кластера для развертывания. <br> Используется только  для DEV-среды на этапе CI.                                                                                                                            |
| `smokeTest`      | Необязательный | Включить/отключить smoke-тесты для приложения. По умолчанию `true`.                                                                                                                                             |

**Пример:**

```
# Список приложений для установки на сервер IBM WebSphere (развертывание приложения)
applications:
"app-bh":
localSubDir: 'package/bh/'
fileName: 'app-bh.ear'
contextRoot: '/some/value/context/root'
```

В данном примере для приложения `"app-bh"` указаны три параметра:
`localSubDir`, `fileName`, `contextRoot`.
Эти параметры говорят о том, что имя EAR-приложения: "`app-bh`", приложение находится в каталоге: "`package/bh/`", для smoke-тестов будет использоваться URL:
`http://backend-ip:backend_port/some/value/context/root`.

Параметры "`deploy_group`", "`config_fp_name`" не указаны, в связи с чем будут использоваться значения по умолчанию:
приложение будет установлено на группу серверов **dmgr**, в качестве имени приложения будет использован параметр `fpi_name` из файла **subsytems.json**.

Если развертывание одного и того же приложения происходит на несколько серверов **dmgr**, то нужно указать приложение и группу серверов, на которую требуется выполнять развертывание. Сделать это можно в секции **applications** при помощи параметров `deploy_group`, `config_fp_name`:

```
# Список приложений для установки на сервер IBM WebSphere (развертывание приложения)
applications:
"app-bh":
localSubDir: 'package/bh/'
fileName: 'app-bh.ear'
contextRoot: '/some/value/context/root'
deploy_group: 'dmgr_2'
config_fp_name: 'pipvip_pl'
```


### Переопределение параметров в custom_property.yml

Параметры развертывания EAR-приложений, указанные в distrib.yml, можно переопределить в файле _**custom_property.yml**_ приложения (описывается в секции `applications_custom`)

**Пример:**

```
# Список приложений для установки на сервер IBM WebSphere (развертывание приложения)
applications_custom:
"app-bh":
localSubDir: 'package/bh/'
fileName: 'app-bh.ear'
contextRoot: '/some/value/context/root'
deploy_group: 'dmgr_2'
config_fp_name: 'pipvip_pl'
```

Для серверов **dmgr** новой группы необходимо добавить в _**secret.yml**_ значения переменных `ansible_user`, `ansible_ssh_pass`, если используются какие-то другие учетные данные. Также, необходимо добавить имя группы в `[hosts:children]`, `[secure:children]`.


## Параметры eXtreme Scale

Параметры развертывания приложений WebSphere eXtreme Scale описывается в секции `applications_xs`:

**Пример:**

```
Список приложений для установки на сервер IBM WebSphere (развертывание приложения):
applications_xs:
"app-xs":
localSubDir: 'package/xs/'
fileName: 'pipvipfileexchange-1.0-SNAPSHOT-dist.ear'
```

Параметры развертывания приложений WebSphere eXtreme Scale, описанные в _**distrib.yml**_, можно переопределить в файле _**custom_property.yml**_ приложения (описывается в `applications_custom_xs`).

**Пример:**

```
# Список приложений для установки на сервер IBM WebSphere (развертывание приложения)
applications_custom_xs:
"app-xs":
localSubDir: 'package/xs/'
fileName: 'pipvipfileexchange-1.0-SNAPSHOT-dist.ear'
```


## Параметры скриптов БД

Параметры конфигурации для внесений изменений в БД с использованием **Liquibase** описываются в секции `dbscripts`.

**Пример:**

```
# Список архивов БД для SQL update
dbscripts:
- file: "package/db/pipvip-db.zip"
  url: "{{ EFS_DB_URL }}"
  schema: "<Прикладная схема хранения>"
  username: "{{ EFS_DB_ADMIN }}"
  password: "{{ EFS_DB_PASS }}"
```

> Для каждой БД должен существовать собственный архив со скриптами, формат описания которых указан в файле **_distrib.yml_**.

По каждому из архивов:
- Файлы Liquibase должны находиться в корневой папке, в частности:
  - Непосредственно файлы **liquibase\*.jar**;
  - Драйвер БД (и опционально любые файлы **\*.jar**), которые будут переданы в **classpath**;
- Файлы change_log, находящиеся также в корневой папке, должны называться:
`0001_changelog.xml 0002_changelog.xml 0003_changelog.xml 0004_changelog.xml 0005_changelog.xml 0006_changelog.xml 0007_changelog.xml 0008_changelog.xml 0009_changelog.xml 0010_changelog.xml 0011_changelog.xml 0012_changelog.xml 0013_changelog.xml 0014_changelog.xml 0015_changelog.xml 0016_changelog.xml`.

Подробнее об использовании Liquibase можно прочитать в разделе [Использование Liquibase](../CDJE-Liquibase/index.md).


### Передача переменных из passwords.conf или _globalJDBC.conf в скрипты БД

При ссылке на переменные из ***passwords.conf*** или ***_globalJDBC.conf***, которые содержат "точку" в имени, необходимо их оборачивать в конструкцию `lookup ('vars', 'var.var.var') | default('')`.
То есть нужно указывать тот же глобальный url из ***_globalJDBC.conf***, на который ссылается в ***fp_name.conf*** для data sources, новые создавать не нужно.

```
# Список архивов БД для SQL update
dbscripts:
- file: "package/db/oracle-db.zip"
  url: "{{ lookup('vars', 'jdbc.UFS_SECURITY.url') }}"
  schema: "<Прикладная схема хранения>"
  username: "{{ lookup('vars', 'jdbc.UFS_SECURITY.user') }}"
  password: "{{ lookup('vars', 'jdbc.UFS_SECURITY.password') }}"
``` 

:::{important}
Блок ***package/conf/distrib.yml*** (секция `dbscripts`) шаблонизируется с ограничениями, так как в нем есть чувствительные данные в виде логина и пароля.
В связи с этим файл участвует не во всех механизмах шаблонизации.
***dbscripts[n].url*** — в url могут использоваться только переменные, содержащиеся в conf/config/parameters/*.conf-файлах с именем url, tablespace, dataspace.  
DB_UPDATE содержит ограниченное количество файлов, участвующих в шаблонизации:
- common.conf.yaml;
- custom_property.conf.yaml;
- _globalJDBC.conf;
- ssl.conf.
:::

Если в дистрибутиве указано несколько наборов скриптов, то для опциональных на полигоне БД (например, архивная) нужно в выражении использовать обертку `lookup()`:

```
#Выбор когда нужно использовать StandIn

dbscripts: "{{ lookup('vars', 'dbScriptsSi') if (isReplicator | default(false)) else lookup('vars', 'dbScriptsAll') }}"


#Выбор когда нужно использовать Postgre

dbscripts: "{{ lookup('vars', 'dbscripts_postgresql') if ( postgresql | default(false) ) else lookup('vars', 'dbscripts_oracle') }}"
```


### Особенности при использовании Postgre DB

В случае использования PostgreSQL надо указывать атрибут `no_db_suffix`:

```
# Список архивов БД для SQL update
dbscripts:
- file: "package/db/postgre-db.zip"
  url: "{{ EFS_PSTGR_DB_URL }}"
  schema: "<Прикладная схема хранения>"
  no_db_suffix: true
  username: "{{ EFS_PSTGR_DB_ADMIN }}"
  password: "{{ EFS_PSTGR_DB_PASS }}"
```

> ВАЖНО:
Архивы скриптов для Oracle и Postgre должны быть отдельные, для исключения наложения драйверов при запуске Liquibase.

В случае использования PostgreSQL c суффиксом:

```
# Список архивов БД для SQL update
dbscripts:
- file: "package/db/pipvip-db.zip"
  url: "{{ EFS_PSTGR_DB_URL }}"
  schema: "<Прикладная схема хранения>{{ DB_SCHEMA_SUFFIX | lower }}"
  no_db_suffix: true
  username: "{{ EFS_PSTGR_DB_ADMIN }}"
  password: "{{ EFS_PSTGR_DB_PASS }}"
  definitions:
  - "postgre_suffix={{ DB_SCHEMA_SUFFIX | lower }}"
```
> В скриптах миграции (properties_block.xml) следует заменить использование параметра `{liquibase.block.dbSuffix}` на `{postgre_suffix}`.

В случае использования списка FailOver БД, список указывается через параметр db_list
Доступные списки БД размещаются в репозитории common:
`ansible/db_lists.yml`.

```
# Список архивов БД для SQL update
dbscripts:
- file: "package/db/test.zip"  
  schema: "test"
  db_list: "{{ ARCH_DB_FO_LIST }}" 
```

Подробнее об использовании Liquibase можно прочитать в разделе [использования списка FailOver БД](../CDJE-Liquibase/db_list.md).

Если в составе одного ZIP-архива находится несколько каталогов с changelog-файлами, то необходимо дополнительно указывать порядок запуска скриптов в параметре 'dirs_include'.

```
# Список архивов БД для SQL update
dbscripts:
- file: "package/db/data-db-app1.zip"
  url: "{{ EFS_DB_URL }}"
  schema: "<Прикладная схема хранения>"
  username: "{{ EFS_DB_ADMIN }}"
  password: "{{ EFS_DB_PASS }}"
  parallel_count: "{{ EFS_PARALLEL_COUNT if EFS_PARALLEL_COUNT is defined else 64 }}"
  initial_extent: "{{ EFS_INITIAL_EXTENT if EFS_INITIAL_EXTENT is defined else '64K' }}"
  # Для запуска Liquibase с параметрами --labels, --contexts
  labels: "test1 or test2"
  contexts: "test2"
  dirs_include:
  - "D-PIR_28-00.000.001"
  - "D-PIR_28-00.000.002"
```


### Передача пользовательских переменных в скрипты БД

```
dbscripts:
- file: "package/db/pipvip-db.zip"
  url: "{{ EFS_DB_URL }}"
  schema: "<Прикладная схема хранения>"
  username: "{{ EFS_DB_ADMIN }}"
  password: "{{ EFS_DB_PASS }}"
  parallel_count: "{{ EFS_PARALLEL_COUNT if EFS_PARALLEL_COUNT is defined else 64 }}"
  initial_extent: "{{ EFS_INITIAL_EXTENT if EFS_INITIAL_EXTENT is defined else '64K' }}"
  #обычные переменные в sql скриптах
  definitions:
  - "liquibase.segment.id={{ SEGMENT_ID }}"
  - "liquibase.stand.type={{ STAND_TYPE }}"
  - "liquibase.sector.id={{ SECTOR_ID }}"
  #сикреты в sql скриптах (create user ${new_user})
  secrets:
  - "new_user={{ lookup('vars', 'jdbc.new_user')"
```

> Помимо пользовательских переменных в скриптах Liquibase всегда доступны: <br>
> `liquibase.block.dbSuffix` автоматически подтягивается из common-репозитория стенда `ansible/common.conf.yml: DB_SCHEMA_SUFFIX`. <br>
> `liquibase.block.id` автоматически подтягивается из common-репозитория стенда `ansible/common.conf.yml: BLOCK_ID`. <br>
>**Для переменных в SQL скриптах:  `liquibase.parallel_count`, `liquibase.initial_extent` ОБЯЗАТЕЛЬНО надо указывать в `dbscripts` переменные: `parallel_count`, `initial_extent`.**

**properties.xml**:

```
<property name="index_parallel_count" value="${liquibase.parallel_count}"/>
<property name="initial_extent" value="${liquibase.initial_extent}"/>
```

**sql скрипты**:

```
Используя property:

PARALLEL ${index_parallel_count} STORAGE (INITIAL ${initial_extent})

Без использования property

PARALLEL ${liquibase.parallel_count} STORAGE (INITIAL ${liquibase.initial_extent})
Технические таблицы Liquibase закодированы согласно требованиям сопровождения Баз Данных
--databaseChangeLogTableName=LIQ_DATABASECHANGELOG
--databaseChangeLogLockTableName=LIQ_DATABASECHANGELOGLOCK
```


### Переключение набора скриптов БД через custom_property.conf.yml в зависимости от сегмента

Наборы скриптов в distrib.yml, можно переключать на стенде с помощью параметров указанных в custom_property.conf.yml.

При миграции дистрибутива, конфигурационный файл загружается с другими конфигурационными файлами в репозиторий приложения.

**Пример:**

```
В дистрибутив добавляется конфигурационный файл custom_property.conf.yml
В нем прописывается какая-либо переменная/переключатель, допустим:

     segmentWithPostgreOnly: true

В distrib.yml указывается набор конфигураций dbscripts:

dbscripts_postgre:
- file: "package/db/test-postgre-db.zip"
  url: "{{ DBMONITOR_POSTGRES_DB_URL }}"
  schema: "test"
  no_db_suffix: true
  username: "{{ DBMONITOR_POSTGRES_DB_ADMIN }}"
  password: "{{ DBMONITOR_POSTGRES_DB_PASS }}"

dbscripts_oracle:
- file: "package/db/test-oracle-db.zip"
  url: "{{ EFS_DB_URL }}"
  schema: "test"
  username: "{{ EFS_DB_ADMIN }}"
  password: "{{ EFS_DB_PASS }}"
  parallel_count: "{{ EFS_PARALLEL_COUNT if EFS_PARALLEL_COUNT is defined else 64 }}"
  initial_extent: "{{ EFS_INITIAL_EXTENT if EFS_INITIAL_EXTENT is defined else '64K' }}"
  definitions:
  - "liquibase.segment.id={{ SEGMENT_ID }}"
  - "liquibase.stand.type={{ STAND_TYPE }}"
  - "liquibase.sector.id={{ SECTOR_ID }}"

Дальше в distrib.yml указывается алгоритм выбора скриптов в формате шаблона Jinja, с использованием параметров из custom_property.conf.yml:

dbscripts: "{{ dbscripts_postgre if segmentWithPostgreOnly else dbscripts_oracle }}"
```


### Загрузка статических файлов на шлюз

```
# Список архивов для установки на nginx сервер
nginx_files:
- { file: 'ui-pipvip-release*.zip', dest: '{{nginx_home_path}}/pipvip' }
# Список архивов для установки на IAG UI
nginx_files:
- { file: 'ui-pipvip-release*.zip', dest: '{{nginx_iag_home_path}}/pipvip' }

# Дополнительные общие библиотеки находящиеся в дистрибутиве в папке libs
SharedLibs:
- name: "BicryptLib"
file: "bicrypt-4.95.jar"
attributes: { description: "Bicrypt Library", isolatedClassLoader: "true" }

# Пути до директорий создаваемых на узлах (nodes) для приложений, использующих дополнительные временные папки
additional_folders:
- '/tmp/folder1'

# Пример заполнения конфигурационного файла, если размещение файлов отличается на разных средах
nginx_files_DomainName1:
- { file: 'fp-app1.zip', dest: '{{ nginx_home_path }}/fp/fp-app1' }
- { file: 'fp-app3.zip', dest: '{{ nginx_home_path }}/fp/fp-app3' }

nginx_files_DomainName2:
- { file: 'fp-app2.zip', dest: '{{ nginx_home_path }}/fp/fp-app2' }

nginx_files_dev:
- { file: 'fp-app1.zip', dest: '{{ nginx_home_path }}/fp/fp-app1' }
- { file: 'fp-app3.zip', dest: '{{ nginx_home_path }}/fp/fp-app3' }

nginx_files: "{{ nginx_files_dev if 'dev' in inventory_dir else nginx_files_DomainName1 if 'ift' in inventory_dir and domain=='DomainName1' else nginx_files_DomainName2 if 'ift' in inventory_dir and domain=='DomainName2' else nginx_files_DomainName if 'psi' in inventory_dir and domain=='DomainName' else nginx_files_DomainName2 if 'psi' in inventory_dir and domain=='DomainName2' else nginx_files_DomainName if 'prom' in inventory_dir and domain=='DomainName' else nginx_files_DomainName2 if 'prom' in inventory_dir and domain=='DomainName2' }}"
```


## Разделение конфигурации по доменам

Если одну и ту же версию поставки необходимо установить в разных доменах она отличается, то нужно дополнительно описывать конфигурацию для разных доменов, используя суффикс "_DomainName1" и "_DomainName2".
**Пример заполнения applications в зависимости от значения переменной domain** (переменная **domain** должна присутствовать на стенде, предназначенном для развертывания).

```
# Список приложений для установки на сервер IBM WebSphere (развертывание приложения) в домене DomainName2
applications_DomainName2:
"ufs-session-master":
localSubDir: 'package/bh/'
fileName: 'ufs-session.ear'
deploy_group: 'dmgr_master'
config_fp_name: 'ufs_session_master'
contextRoot: '/ufs-session/environment/product'

# Список приложений для установки на сервер IBM WebSphere (развертывание приложения) в домене DomainName1
applications_DomainName1:
"ufs-session-master":
localSubDir: 'package/bh/'
fileName: 'ufs-session.ear'
deploy_group: 'dmgr_master'
config_fp_name: 'ufs_session_master'
contextRoot: '/ufs-session/environment/product'

# Результирующий список приложений для установки на сервер IBM WebSphere в зависимости от значения переменной domain
applications: "{{ applications_DomainName2 if domain=="DomainName2" else applications_DomainName1 }}"
# Тайм-аут для повторного запуска smoke-тестов. По-умолчанию используется значение 300 сек.
smoke_timeout: 180
```

Параметр версии релиза (используется в пилоте контейнеризации).

**Пример:**

```
# Версия релиза. Без пробелов, без подчеркиваний и тире, как в примере, используется при развертывании в контейнерах, чтобы можно было в рамках одного проекта OpenShift развернуть несколько релизов сервиса
release:
version: 'ver185'
```


### Расширенные дымовые тесты

Пример секции которую нужно заполнить для запуска более детальных smoke-тестов: 

```
smoke_test_level: "extended"

smoke_checks:
# для каждого application указывается свой набор проверок. Далее идет пример для application с наименованием "data-dictionary-manage"
"data-dictionary-manage":

    # в поле rest указывается ссылка, относительно IP сервера (а не относительно context root)
    - rest: '/ufs-dictionary-manager/environment/product'
 
    # searchPattern: Опциональное поле. В поле searchPattern указывается регулярное выражение, которое будет проверять ответ на запрос по REST сервису,
    # указанному выше в поле rest. Smoke-тест завершится успешно только тогда, когда данное регулярное выражение вернет не пустой результат.
    # Smoke-тест завершается неудачей тогда, когда ответ от сервера имеет код отличный от 200 или указанное регулярное выражение не возвращает результатов.
    # При отсутствии данного поля по умолчанию считается, что оно заполнено пустым регулярным выражением, т.е. результат проверки по такому пустому шаблону всегда будет положительный.
    # Если необходима сверка версий дистрибутива и приложения, развернутого на WAS, то необходимо использовать переменную '{{ distribVersion }}'.
    searchPattern: '(?i).*SUCCESS'
      
    # errorPattern: Опциональное поле (ПО ФАКТУ: если не указать, то тест падает).
    # В поле указывается регулярное выражение, которое будет проверять ответ на запрос по REST сервису, указанному выше в поле rest.
    # Smoke-тест завершится неудачей в случае, если указанное регулярное выражение вернет результат (даже если регулярное выражение из searchPattern так же вернуло не пустой результат).
    # При отсутствии данного поля smoke-тест завершится неудачей только
    # если сервер вернет HTTP-код, отличный от 200 или регулярное выражение из searchPattern вернет пустой результат.
    errorPattern: '(?i).*ERROR'
 
    # method: Опциональное поле. Тип запроса для данного REST, может быть одним из поддерживаемых типов запросов ('GET', 'POST', 'PUT', 'HEAD', 'DELETE', 'OPTIONS', 'REFRESH' ...)
    method: 'POST'
 
    # body: Опциональное поле. Тело запроса для данного REST.
    body: 'Test Request body'
 
    # header_content_type: Опциональное поле. Заголовок Content-Type для данного данного REST.
    header_content_type: 'application/json'

"data-dictionary-service":
- rest: '/data-dictionary-service/environment/product'
searchPattern: '(?i).*SUCCESS'
errorPattern: '(?i).*ERROR'
method: 'POST'
body: 'Test request'
header_content_type: 'application/json'
- rest: '/data-dictionary-service/rest/debug/hc'
searchPattern: '(?i).*SUCCESS'
errorPattern: '(?i).*ERROR'

"data-dictionary-load":
- rest: '/data-dictionary-load/environment/product'
searchPattern: '(?i).*SUCCESS'
errorPattern: '(?i).*ERROR'
- rest: '/data-dictionary-load/rest/debug/hc'
searchPattern: '(?i).*SUCCESS'
errorPattern: '(?i).*ERROR'



Пример: одно приложение с продвинутым smoke-тестом и одним healthcheck:

smoke_test_level: "extended"
smoke_checks:
# Для каждого указанного REST-запроса будет выполнен HTTP-запрос, результат которого проверен по regexp.
# Тест будет успешен только в случае если найдено хоть одно совпадение с searchPattern И
# не найдено ни одного совпадения с errorPattern.
# Пояснение разбора regexp:
# (?is) - i - игнорируем регистр, s - под маску . и * попадают также символы перевода строки.
# [^\\w]+success[^\\w,]+true[^\\w]+ - _хотя_бы_1_символ_не_слова_, подстрока success,
#                                     _хотя_бы_1_символ_не_слова_и_не_запятая_, подстрока true,
#                                     _хотя_бы_1_символ_не_слова_
"ufs-session-master":
- rest: '/ufs-session-master/rest/environment/product'
searchPattern: '(?is)[^\\w]success[^\\w,]+true[^\\w].*?[^\\w,]+{{ distribVersion }}[^\\w]'
errorPattern: '(?i)[^\\w]\"error\"[^\\w]'
- rest: '/ufs-session-master/rest/healthcheck'
searchPattern: '(?is)[^\\w]success[^\\w,]+true[^\\w].*?[^\\w]body[^\\w,]+OK[^\\w]'
errorPattern: '(?i)[^\\w]\"error\"[^\\w]'
method: 'POST'
header_content_type: 'application/json; charset=utf-8'
```

Запуск более детальных smoke-тестов регулируется переменной smoke_test_level. Если переменная не задана, запускаются обычные smoke-тесты (проверяется, что по `uri = context root` приложения возвращается ответ с кодом 200). Если переменная задана, то будет использован словарь, в котором должны быть описаны дополнительные REST-запросы и регулярные выражения для проверки ответа от сервера приложений на поступивший REST-запрос.


### Настройка маршрутизации по потребителям

По умолчанию при выборе одного из сценариев: NGINX_DEPLOY, NGINX_II_DEPLOY, NGINX_MM_DEPLOY, будут считываться конфигурационные файлы locations и upstreams.

Чтобы вместо файлов **locations** и **upstreams** использовать файлы **nginx-iag-nodes.json.j2**, **nginx-iag-routing.json.j2**, **nginx-iag-services.json.j2**, необходимо в distrib.yml добавить:
`nginx_iag_mode: true`


#### Установка маркеров на ММВ, если в дистрибутиве нет настроек для PL-части

Для того чтобы пропустить шаг с выполнением роли нужно добавить в distrib.yml или в custom_property.yml:

```
# В случае развертывания на NGINX IAG
nginx_iag_mode: true

# Для пропуска Nginx / Nginx_UI
nginx_ui_skip_deploy: true

# Для пропуска Nginx_II
nginx_ii_skip_deploy: true

# Для пропуска Nginx_MM
nginx_mm_skip_deploy: true


# Для пропуска Nginx_EX
nginx_ex_skip_deploy: true


# Для пропуска Nginx_любой
nginx_любой_skip_deploy: true
```

Если требуется пропустить выгрузку в Реестр сервисов, то необходимо в дистрибутив добавить пустой файл:

- package/conf/eag/nginx-eag.json.j2

или (для **nginx_iag_mode: true**):

- package/conf/global/iag/nginx-iag-services.json.j2 
- package/conf/global/iag/nginx-iag-routing.json.j2 
- package/conf/iag/nginx-iag-nodes.json.j2

Ссылка с описанием обновления конфигурации для нескольких версий приложения: 

**Пример списков сценариев по умолчанию**:

```
playbooks_default:
"default": ["WAS_SMOKE"]                       # Список сценариев по-умолчанию
"marker": ["FP_CONF_CHECK", "WAS_SMOKE"]       # Список сценариев прохождение которых влияет на формировние маркера
```

Можно записывать настройку любым из двух способов: `playbooks_default` (как в примере) и `"playbooks_default"` (с кавычками).


### Конфигурационные файлы компонента AutoInstaller (AENG)

Для того чтобы выполнить развертывание на разные dmgr, необходимо для каждого EAR подготовить свои конфигурационные файлы с описанием необходимых ресурсов на WebSphere.

Для eXtreme Scale (XS) в конце имени конфигурационных файлов добавить “_xs”. Например, fp_name_xs.json (fpname — код приложения, например vklad).

Для Presentation Layer (PL) в конце имени конфигурационных файлов добавить “_pl”. Например, fp_name_pl.json.
