# Настройка приложения

## Порядок настройки

Приложение настраивается покомпонентно в зависимости от состава поставки.

## Параметры настройки

### Параметры настройки компонента AutoInstaller (AENG)

Интеграция окружения с AENG осуществляется с помощью задания параметров настроек, указываемых в файле *installer.properties*. При необходимости могут использоваться дополнительные файлы, импортируемые в основном файле, включая файл *secret.properties*.
Все эти файлы располагаются в том же репозитории, что и запускаемый сценарий.

Содержание файла *installer.properties* зависит от сценария установки, но помимо сценарно-зависимых параметров, он может
содержать также и служебные. Cписок служебных параметров представлен в таблице ниже.

Параметры настройки и эксплуатации:

| Параметр                         | Значение по умолчанию                                   | Назначение                                                                                                                                                 |
|----------------------------------|---------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `installer.properties.file`      | `./installer.properties` <br> и <br> `./installer.yaml` | Путь к файлу параметров.                                                                                                                                   |
| `installer.secrets.file`         | `./secret.properties`                                   | Путь до зашифрованного файла параметров.                                                                                                                   |
| `installer.secrets.password`     | –                                                       | Параметр для расшифровки зашифрованного файла параметров.                                                                                                  |
| `installer.scenario.file`        | `./tasks.json`                                          | Путь до файла сценария (задается в Jenkins job, но может переопределяться и тут).                                                                          |
| `installer.secrets.encType`      | `vault`                                                 | Тип шифрования файла параметров (`vault` или `openssl` — aes-256-cbc).                                                                                     |
| `installer.outputs.file`         | `Путь к сценарию` + `~/output.json`                     | Путь до служебного файла.                                                                                                                                  |
| `installer.encoding`             | `utf-8` везде, и `cp866` в cmd                          | Кодировка сценария.                                                                                                                                        |
| `installer.reversePropPriority`  | `false`                                                 | Вспомогательный параметр, включает приоритет `vars` над картой параметров.                                                                                 |
| `installer.pool.limit`           | `10`                                                    | Лимит на число параллельных запусков.                                                                                                                      |
| `installer.props.import`         | –                                                       | Дополнительные файлы параметров (указываются через запятую).                                                                                               |
| `installer.crumb`                | Автоматически                                           | Принудительно указать, использовать ли `crumb` при авторизации в Jenkins. Значения: `true`/`false`                                                         |
| `installer.writeJenkinsParams`   | `false`                                                 | Флаг принудительного отключения записи параметров запуска Jenkins job в служебный файл (актуально лишь для режимов отличных от **prom**).                  |
| `installer.jenkinsCount`         | `5`                                                     | Количество попыток обращения к серверу при запуске удаленной Jenkins job.                                                                                  |
| `installer.interrupt.prop.name`  | `installerInterrupt`                                    | Путь к файлу, в котором хранится информация об интерактивном вводе данных.                                                                                 |
| `installer.read.period`          | `2`                                                     | Время в секундах, через которое считывается файл для перерисовки таблицы и интерактивного взаимодействия.                                                  |
| `installer.git.cred.scenario`    | Credentials, под которыми запущена Jenkins job.         | ID Jenkins credentials для доступа к сценарию.                                                                                                             |
| `installer.nexus.full.url`       | –                                                       | Адрес Nexus для выгрузки дистрибутива AutoInstaller до репозитория включительно.                                                                           |
| `installer.nexus.base.url`       | `https://<nexus.domain>/nexus/`                         | Базовый адрес Nexus для выгрузки дистрибутива AutoInstaller.                                                                                               |
| `installer.nexus.repo`           | `Nexus_PROD/`                                           | Репозиторий с дистрибутивом AutoInstaller (не используется в `installer.nexus.full.url`).                                                                  |
| `installer.nexus.group`          | `Nexus_PROD/`                                           | **groupId** для дистрибутива AutoInstaller.                                                                                                                |
| `installer.nexus.artifactId`     | `AUTOINSTALLER`                                         | **artifactId** для дистрибутива AutoInstaller.                                                                                                             |
| `installer.jdk.tool`             | `null`                                                  | Имя Java tooling.                                                                                                                                          |
| `installer.clean.ws.enabled`     | `false`                                                 | Флаг очистки рабочего пространства после выполнения сценария.                                                                                              |
| `installer.push.service.enabled` | `true`                                                  | Флаг `commit`/`push` служебного файла после выполнения.                                                                                                    |
| `installer.state`                | -                                                       | Список папок, которые, помимо служебного файла, будут загружены в репозиторий сценария (необходимо указывать через запятую).                               |
| `installer.extended.debug`       | `false`                                                 | Флаг включения расширенного лога — вывода списка параметров в основной карте. Если `true`, то выводит на старте сценария, если `false`, то на каждом шаге. |
| `installer.secrets.debug`        | `false`                                                 | Флаг включения расширенного лога — вывода списка параметра в карте шифрованны параметров. Если `true`, то выводит на старте сценария.                      |
| `installer.reimport.props`       | `on`                                                    | Флаг, который говорит о том, нужно ли перечитывать файлы параметров на каждом шаге. Для отключения нужно указать off.                                      |
| `installer.profiling`            | `false`                                                 | Флаг для включения режима профилирования.                                                                                                                  |
| `installer.use.bashtemplator`    | `false`                                                 | Флаг использования bashtemplator для шаблонизации сценария, вместо Jinjava (помимо `true`/`false` может принимать значение `mixed`).                       |
| `installer.log.level`            | `DEBUG`                                                 | Флаг для изменения уровня логирования.                                                                                                                     |
| `installer.cmd.autoset.e`        | `false`							                                   | Флаг, при включении которого в любые cmd-команды в начало добавляется `set -e` (прерывать с ошибкой выполнение при падении на команде).	                  |
| `installer.view.unrunSteps`      | `true`                                                  | Флаг исключения из отображения в таблице отключенных, пропущенных или незапущенных шагов.                                                                  |

Параметры взаимодействия со средой функционирования:

| Параметр                              | Значение по умолчанию             | Назначение                                                                      |
|---------------------------------------|-----------------------------------|---------------------------------------------------------------------------------|
| `installer.hashiCorp.enable`          | `false`                           | Флаг включения работы с HashiCorp.                                              |
| `installer.hashiCorp.url`             | –                                 | Адрес HashiCorp.                                                                |
| `installer.hashiCorp.logon.url`       | `/v1/auth/approle/login`          | Адрес в API для авторизации HashiCorp.                                          |
| `installer.hashiCorp.nexus.role`      | –                                 | `appRole`, под которой получаются данные из HashiCorp.                          |
| `installer.hashiCorp.nexus.path`      | –                                 | Путь к запрашиваемым AENG данным о пароле Nexus в HashiCorp.                    |
| `installer.hashiCorp.secret.path`     | –                                 | Путь к запрашиваемым AENG данным о пароле расшифровки secret-файла в HashiCorp. |
| `installer.hashiCorp.secret.role`     | –                                 | `appRole`, под которой получаются данные из HashiCorp.                          |
| `installer.hashiCorp.secret.token`    | `installer.hashiCorp.secret.role` | Тоже самое, что role, оставлено для совместимости с арх. постановкой.           |
| `installer.hashiCorp.second.stage`    | `true`                            | Флаг включения второго этапа.                                                   |
| `nexusUrl`                            | `https://<nexus.domain>/nexus/`   | Адрес Nexus.                                                                    |
| `installer.jenkins.nexus.jenkinsCred` | –                                 | Jenkins credentials для доступа к Nexus.                                        |
| `scenarioGitUrl`                      | –                                 | Адрес Git-репозитория.                                                          |


### Параметры настройки компонента Deploy tools (CDJE)

#### environment.json

Интеграция окружения с CDJE осуществляется с помощью задания параметров настроек, указываемых в файле ***environment.json***. Файл _environment.json_ находится в репозитории с **common**.

Содержание файла *environment.json* выглядит следующим образом (описания параметров указаны в закомментированных строках):

```json
    {"!__default": {                                                        // Блок с настройками по умолчанию. В ЭТОМ БЛОКЕ НИЧЕГО ПРАВИТЬ НЕ НУЖНО — ОН ПОСТОЯННО ОБНОВЛЯЕТСЯ И ПЕРЕТИРАЕТСЯ
    "deployStages" : [                                                      // Этапы развертывания, При совпадении запущенных в текущей сборке сценариев (playbooks) с одним из элементов, запускаются функциональности отправки в объективный мониторинг, проброс заголовков при скачивании дистрибутива
    /*
        ["WAS_FPI_DEPLOY", "DB_UPDATE"],
        ["WAS_FPI_DEPLOY"]
        OR
        "WAS_FPI_DEPLOY",
        "DB_UPDATE"
    */
    ],
    "doNotCheckInventoryOnNull": "false",                                   // Флаг включения/выключения скипа проверки инвентори на пустоту (при true — инвентори может быть пустым, при false будет падать с ошибкой, если пустой)
    "forcePreCheck": "true",                                                // Флаг вкл/выкл режима принудительного PreCheck с падением шаблонизатора в случае наличия нераскрытых параметров
    "kubeDeploySafeMode": "false",                                     // Флаг проверки иммутабельности критичных полей Kubernetes/ОpenShift-конфигураций Istio
    "kubePrecheck": "warning",                                         // Флаг включения/выключения валидации конфигураций дистрибутива Kubernetes/ОpenShift и валидации имен .conf-файлов; fail/warning/off-режимы
    "bluegreen":"false",                                                    // Флаг использования blue-green развертывания, по умолчанию — false, если true — в Jenkins job появится отмеченный USE_BLUEGREEN
    "approveGreen": "false",                                                // Флаг подтверждения перед запуском — green, по умолчанию — false, если true, то после завершения установки на blue-хостах и перед запуском на green будет выведено подтверждение
    "openshiftMultiClusters"                                                // "<переключатель (true/false) механизма для работы с несколькими кластерами. При активации часть параметров OpenShift будет браться из файла multiClusters.json>"
    "openshiftNginx"                                                        // "<переключатель(true/false) механизма балансировки трафика из nginxIAG в OpenShift>"
    "openshiftSecretsFilters"                                               // "<переключатель(true/false) механизма разукрупнения секретов –— установка только нужных секретов, описанных в distrib.yml>"
    "credentials": {
         "SshKeyCreds"         : "_template_",                              // Credential ID для доступа в репозитории Git с использованием ssh-ключей (ssh ключ)
         "UserPassCreds"       : "_template_",                              // Credential ID для доступа в хранилище Nexus с использованием base аутентификации (логин/пароль)
         "ZabbixCred"          : "registry_user_cred",                      // Credential ID для доступа к API Zabbix
         "shiftDeployJobCred"  : "user_pass_tech",                          // Credential ID для Jenkins job развертывания приложения в контейнере (логин/пароль)
         "shiftDeployJobToken" : "user_pass_tech",                          // Credential ID для job развертывания приложения в контейнере (Authentication Token)
         "testJobCred"         : "<...>",    // Credential ID для job АФТ (логин/пароль)
         "testJobToken"        : "token_tech",                              // Credential ID для job АФТ (Authentication Token)
         "jenkinsQAkitCred"    : "<....>",    // Credential ID для Jenkins job закрытия тикета на тестирование (логин/пароль)
         "jenkinsToken"        : "token_tech",                              // Credential ID для пайплайна AD job (Authentication Token)
         "jenkinsCred"         : "tech_creds",                              // Credential ID для job — пайплайн AD (логин/пароль)
         "oggSecretVaultCred"  : "vault_ogg_secret"                         // Credential ID для пайплайна OGG jov (токен для доступа к операции управления процессами OGG)
    },
    "requiredSectorIdInSubsystem": "true",                                  // Специально для клиента включает обязательное переопределение sectorId для каждого приложения в subsystems.json
    "cloneRepoViaBash": "false",                                            // false - выкачка файлов из битбакета через плагин, true - pfuheprf файлов из GitLab/Bitbucket через команду
    "enableFastGit": "false",                                               // когда true, включается shallow clone и прочие логики на ускорение выкачивания файлов из GitLab/Bitbucket
    "propsPlaceholdersCompatability": "true",                               // false - выключение преобразования и раскрытия legacy плейсхолдеров ${} в процессе шаблонизации
                                                                            // SSH GIT путь до репозитория с белым списком версий, допущенных к установке. Если не задано, то возможность использования белых списков отключена.
    "efsReleaseDistribRepo"      : "ssh://<bitbucket_address>/efs_releases",
                                                                            // Ветка в текущем репозитории. Eсли не задано, но задано efsReleaseDistribRepo, то по умолчанию считать "master"
    "efsReleaseDistribBranch"    : "master",
                                                                            // Файл в в текущем репозитории. Если не задано, но задано efsReleaseDistribRepo, будет выводиться ошибка.
                                                                            // Согласованная структура файла: https://<projects_address>/DEVOPSEFS/repos/efs_releases/browse/psi.yaml
    "efsReleaseDistribFile"      : "psi.yml",
    "acl_common" : []                                                       // Список пользователей, для доступа к редактированию репозиториев Common через UI-admin. Пустое значение указывает на запрет всем.
    "alpha": {                                                              // Блок значений по умолчанию для домена Альфа (например, домен указывается в common.conf.yml в параметре domain или переопределяется в jenkins.env.SEGMENT)
      "nexus_host": "https://<nexus_address>"                               // Адрес хранилища nexus для выбранного сегмента сети (например alfa)
    },
    "sigma": {
      "nexus_host": "<nexus_host_address>",
      "serviceRegistry": "false"                                            // Параметр, который отключает функцию выгрузки в реестр сервисов, по умолчанию функция включена)
    },
    "psidss": {
      "nexus_host": "<nexus_host_address>",
      "gitBaseUrl": "http://<psidss-bitbucket_address>"                     // Адрес Git'a для сети psidss
    },
    "playbooks_default":{
      "default": ["WAS_SMOKE"],                                             // Списки сценариев (playbooks) по умолчанию
      "marker": ["WAS_SMOKE"]                                               // Списки сценариев (playbooks) по умолчанию с созданием флагов
    },
    "atVersionFlags":{                                                      // Настройки получения версии дистрибутива АФТ из флагов
      "parentEnv": "dev",                                                   // Стенд, во флагах которого будет осуществлен поиск версии дистрибутива АФТ
      "api": ["smoke", "smart_regress", "nf"],                              // Префикс флагов, в которых будет осуществлен поиск версии API-тестов
      "ui": ["smoke_ui"]                                                    // Префикс флагов, в которых будет осуществлен поиск версии UI-тестов
    },
    "qgFlags": {                                                            // Настройки флагов QG
      "bvt": {                                                              // Префикс имени флага, к нему будет добавлено 'ok' или 'err'
        "checkStages": ["WAS_SMOKE"],                                       // Наименование стейджа (или списка stages), который должен завершиться успешно для размещения флага 'ok'
        "stand": "bar"                                                      // Стенд/перечень стендов, для которых будет установлен данный QG-флаг
      },
      "smoke": {
        "checkStages": ["AFT_RUN_SMOKE"],
        "stand": ["ift", "psi"]
      },
      "smoke_ui": {
        "checkStages": ["AFT_RUN_UI"],
        "stand": ["ift", "psi"]
      },
      "smart_regress": {
        "checkStages": ["AFT_RUN_SMOKE"],
        "stand": ["msv", "ift", "psi"]
      },
      "nf": {
        "checkStages": ["AFT_RUN_SMOKE"],
        "stand": ["ift", "psi"]
      }
   },
    "manual_qa": {                                                          // Название флагов для пайплайна Manual QA job (данные флаги доступны только на средах ИФТ и ПСИ)
        "ift": "qa",
        "psi": "uat"
    },
    "ULA": {                                                                // Реквизиты ULA
      "groupId": "Nexus_PROD",
      "artifactId": "<...>",
      "version": "1.*",
      "classifier": "distrib",
      "packaging": "jar",
      "ula_url": "http://<ula_address>"
    },
    "servicePeriods": {                                                     // Технологические окна (для работы Scheduler)
      "Пн": ["00:00-07:00", "12:30-14:00"],
      "Вт": ["00:00-07:00", "12:30-14:00", "17:00-19:00"],
      "Ср": ["00:00-07:00", "17:00-19:00"],
      "Чт": ["12:30-14:00", "17:00-19:00"],
      "Сб": ["00:00-07:00"],
      "Вс": ["12:30-14:00"],
    },
    "nginxParallel": "false",                                               // Запуск ролей развертывания на NGINX в параллель
    "schedullerArtifatCheckLimit": 5,                                       // Кол-во версий дистрибутива приложения, которые будут проверены для установки в Scheduler
    "emailList": [ "personal_email@mail.<domain>.ru" ],                      // Адреса рассылок отчетов работы Scheduler
    "nexus_host"          : "<nexus_host_address>",                         // Адрес хранилища Nexus по умолчанию
    "nexus_repo"          : "Nexus_PROD",                                   // Репозиторий в хранилище Nexus
    "nexus_timeout"       : 60,                                             // Таймаут запросов в Nexus , сек
    "playbook_ssd"        : "playbook_fpi.yml",                             // Название файла-сценария (playbook) для скриптов
    "playbook_ssd_security": "playbook_fpi_security.yml",                   // Название файла-сценария (playbook) для скриптов Security job
    "securityInventory"   : "UTIL_SECURE",                                  // Название inventory для Security job
    "jdk"                 : "JDK_1.7_45_Linux",                             // JDK на Jenkins  slave (общая)
    "jdkAt"               : "jdk8",                                         // JDK на Jenkins  slave для АФТ
    "mvnAt"               : "Maven 3.3.9",                                  // Maven на Jenkins  slave для АФТ
    "iag"                 : "true",                                         // Если "true", то в меню пайплайна появляется список выбора репозитория с конфигами "current", "last", "previous"
    "jenkinsQAkit"        : "http://<jenkins_address>/job/OPIR/job/SRV/job/SPCloseTicket",                  // URL job закрытия тикета на тестирование
    "testsJob"            : "http://localhost/atJob",                                                       // URL АФТ job
    "testsJobMvn"         : "http://localhost/atJobMvn",                                                    // URL АФТ 2.0 (maven) job
    "testsJobSpo"         : "http://localhost/atJobSPO",                                                    // URL АФТ job для SPO job (EDOIN-2521)
    "maxLogSize"          : 500,                                                                            // Максимальный размер лог-файла (Mb). В случае превышения, работа пайплайна будет прервана
    "addMarker"           : "false",                                                                        // Включение/выключение добавления маркера в Nexus
    "jobLogCopy"          : "false",                                                                        // Копирование каталога ANSIBLE_LOG на сервер логирования
    "ticketID"            : "false",                                                                        // Если "true", то в параметрах Jenkins job будет erfpfy TICKET_ID (нужен для полигона стирования)
    "idParentStand"       : "null",                                                                         // Стенд, маркер успешного прохождения которого требуется (если null, то отключено)
                                                                                                            // Можно указать только префикс, тогда будет осуществлен поиск маркера <постфикс>*.ok, или указать название флага полностью (bvr_ok.flag)
    "ignoreErors"         : "false"                                                                         // Если "true", то будут игнорироваться ошибки ansible-ролей
    "dpLibUrl"            : "ssh://<bitbucket_address>/commonlib/pipeline_gateways_lib.git",                // Для обновления DataPower. Путь к репозиторию библиотеки, представляемой отделом шлюзовых решений
    "dpAnsibleGitUrl"     : "ssh://<bitbucket_address>/COMMONLIB/ansible_dp_roles.git",                     // Для обновления DataPower. Путь к репозиторию роли Ansible, представляемой отделом шлюзовых решений
    "dpVarsFiles"         : "vars_dp.yml vars_con.yml secret.yml",                                          // Для обновления DataPower. Список конфигурационных файлов для настройки процесса обновления IBM Data Power
    "use_lieberman"       : "false"                                                                         // Для обновления DataPower. Переключение режимов использования источников шифрованных учетных данных Lieberman/ansible secret (по умолчанию secret.yml)
    "nexusMavenMetadataAuth": "false",                                                                      // Отключение авторизации для maven-metadata.xml
    "schedullerArtifatCheckLimit": 10,                                                                      // Лимит на поиск успешных версий в планировщике
    "bwListRepoUrl": "ssh://<bitbicket_address>/ci00428440/ci00380023_efs_black_white_lists.git",           // Репозиторий с глобальными черно/белыми списками
    "bwListRepoBranch" : "develop",                                                                         // Ветка, из которой должны браться глобальные черные/белые списки
    "bwCheckMode" : "off",                                                                                  // Режим работы глобальных ч/б списков, подробнее о них можно прочитать по ссылке (см. ссылку в конце страницы)
    "useMavenForDownload": "false",                                                                         // Переключение выгрузки установщика на maven. Если выключен — будет выгружаться по rest-запросу. Выгрузка зависимых дистрибутивов (например, разделение common) возможно лишь с включением этого параметра
    "nexus.plugins.repo.url": "https://<nexus_address>/content/repositories/Nexus_PROD/",                   // Репозиторий, в котором хранятся плагины maven (используется только если useMavenForDownload = "true")
    "nexus.repo.url": "https://<nexus_address>/content/repositories/Nexus_PROD/",                           // Репозиторий, в котором хранятся дистрибутивы (используется только если useMavenForDownload = "true")
    "installerOutput": "./",                                                                                // Локальный путь для распаковки установщика (используется только если useMavenForDownload = "true")
    "distrOutput": "./ansible/tmp/nexus",                                                                   // Локальный путь для распаковки дистрибутива (используется только если useMavenForDownload = "true")
    "platform": {                                                                                           // Соответствие версии платформы версиям "curr", "last", "prev"
      "curr": "R18.3",
      "last": "R18.5",
      "prev": ""
    },
    "smsEnable": "true",                                                                                    // Если данный параметр включен, то происходит отправка СМС-уведомления ПОСЛЕ сборки
    "smsPlaybooks": ["NGINX_DEPLOY", "WAS_FPI_DEPLOY"],                                                     // Список сценариев (playbooks), по которым требуется отправка СМС-уведомлений
    "smsInitReport" : "true",                                                                               // Если данный параметр включен, то происходит отправка СМС-уведомления ДО сборки
    "zabbix_suppress" "false",                                                                              // Если параметр включен, то происходит подавление событий Zabbix при деплое на WAS
    "platformVersionCheckMode": "false",                                                                    // Если данный параметр включен, то в случае несоответствия версии платформы из файла ci00380023_efs_releases с той, которая выбрана в Jenkins job, установка будет прервана.
                                                                                                            // "warningCheck" -- только warning, "failedCheck" -- failed
                                                                                                            // Может принимать значения ['false', 'warningCheck', 'failedCheck']
    "ogg_block_names": [                                                                                    // Список блоков для пайплайна OGG job
      "arch1",                                                                                              // Первичная миграция конфигурационных файлов для репозитория "ci00380023_efs_<channel>_golden_gate_<envir>.conf"
      "b1",                                                                                                 // производится для всех блоков из этого списка.
      "b2",
      "si1"
    ],
    "jaas_keys_overwritre": "true",                                                                         // Разрешить запись JAAS в файл паролей в репозиторий Common.
                                                                                                            // При отсутствии переменной или наличии переменной со значением "false" сценарий (playbook) завершает работу.
    "efsReleaseRepo": "https://<bitbucket_project_address>/CI00428440/repos/ci00380023_efs_releases",       // Репозиторий с соответствиями версий дистрибутивов приложения с версиями платформы
    "efsReleaseBranch": "master",                                                                           // Ветка репозитория с соответствиями версий дистрибутивов приложений с версиями платформы
    "preventRemoteJobStart":"false"                                                                         // Запрет на удаленный вызов Deploy job, минуя пользовательский интерфейс Jenkins (через REST API Jenkins)
    "remoteJobStartTimeout":5                                                                               // Минимальное время необходимое для запуска job из интерфейса Jenkins
    "envFastSecureRole": "false",                                                                           // Параметр для активации режима быстрого развертывания Security job
    "installer"           : {                                                                               // Реквизиты AENG в хранилище Nexus
       "common": {
              "groupId": "Nexus_PROD",
              "artifactId": "<...>",
              "version": "D-01.001.00-*",
              "classifier": "distrib",
              "packaging": "zip"
            },
        "migration": {
              "groupId": "Nexus_PROD",
              "artifactId": "<...>",
              "version": "D-01.001.00-*",
              "classifier": "distrib",
              "packaging": "zip"
            },
    "playbooks_fpi": {                                                                                        									// Сценарий (playbook) для пайплайна AutoDeploy
        "DB_UPDATE"                         : {"id": 1, "description": "Запуск Liquibase скриптов"},          									// id — порядковый номер в списке сценариев в меню пайплайна
        "NGINX_DEPLOY"                      : {"id": 2, "description": "Установка PL-компонентов приложения на группы серверов nginx/nginx_ui"},
        "NGINX_II_DEPLOY"                   : {"id": 3, "description": "Установка PL-компонентов приложения на группу серверов nginx_ii"},
        "NGINX_MM_DEPLOY"                   : {"id": 4, "description": "Установка PL-компонентов приложения на группу серверов nginx_mm"},
        "WMQ_UPDATE_FP"                     : {"id": 5, "description": "Создание/обновление объектов WebSphere MQ"},
        "WAS_FPI_XS_GRID_DEPLOY"            : {"id": 6, "description": "Установка XS grid на WebSphere XS"},
        "WAS_STOP_SERVER"                  : {"id": 7, "description": "Остановка сервера WebSphere AS"},
        "WAS_CLEAR_TEMP"                    : {"id": 8, "description": "Удаление временных файлов WebSphere AS"},
        "WAS_FPI_COMMON"                    : {"id": 9, "description": "Настройка общих параметров WebSphere AS"},
        "WAS_FPI_INSTALL"                   : {"id": 10, "description": "Настройка ресурсов приложения на WebSphere AS"},
        "WAS_FPI_DEPLOY"                    : {"id": 11, "description": "Установка BH-компонентов приложения на WebSphere AS"},
        "WAS_START_SERVER"                 : {"id": 13, "description": "Запуск сервера WebSphere AS"},
        "WAS_SMOKE"                         : {"id": 14, "description": "Запуск smoke тестов"},
        "WAS_RUN_AUTOTEST"                  : {"id": 15, "description": "Запуск АФТ(smoke)"},
        "WAS_RUN_UI_AUTOTEST"               : {"id": 21, "description"  "Запуск АФТ(ui)"},
        "VERSION_SNAPSHOT_SEARCH"           : {"id": 16, "description": "Проверка наличия SNAPSHOT модулей в дистрибутиве приложения"},
        "MIGRATION_FP_CONF"                 : {"id": 17, "description": "Миграция конфигурационных файлов приложения"},
        "MIGRATION_AFT_CONF"                : {"id": 18, "description": "Миграция тестовых данных приложения и настроек АФТ"},
        "UPDATE_DP"                         : {"id": 19, "description": "Обновление DataPower"},
        "DEPLOY_TO_OPENSHIFT"               : {"id": 20, "description": "Развертывание приложения в контейнере"},
        "OPENSHIFT_INGRESS_EGRESS_DEPLOY"   : {"id": 21, "description" "Установка ingress/egress в OpenShift"},
        "OPENSHIFT_EXTRACT_DUMP"            : {"id": 22, "description": "Выгрузка дампов из Openshift POD's"},
        "OPENSHIFT_INGRESS_DEPLOYMENT"      : {"id": 23, "description": "Установка ingress Deployment в OpenShift"},
        "OPENSHIFT_INGRESS_SERVICE"         : {"id": 24, "description": "Установка ingress Service в OpenShift"},
        "OPENSHIFT_INGRESS_GATEWAY"         : {"id": 25, "description": "Установка ingress Gateway в OpenShift"},
        "OPENSHIFT_INGRESS_ENVOYFILTER"     : {"id": 26, "description": "Установка ingress EnvoyFilter в OpenShift"},
        "OPENSHIFT_INGRESS_VIRTUALSERVICE"  : {"id": 27, "description": "Установка ingress VirtualService в OpenShift"},
        "OPENSHIFT_INGRESS_ROUTE"           : {"id": 28, "description": "Установка ingress Route в OpenShift"},
        "OPENSHIFT_INGRESS_DSR"             : {"id": 29, "description": "Установка ingress DestinationRule в OpenShift"},
        "OPENSHIFT_EGRESS_DEPLOYMENT"       : {"id": 30, "description": "Установка egress Deployment в OpenShift"},
        "OPENSHIFT_EGRESS_SERVICE"          : {"id": 31, "description": "Установка egress Service в OpenShift"},
        "OPENSHIFT_EGRESS_GATEWAY"          : {"id": 32, "description": "Установка egress Gateway в OpenShift"},
        "OPENSHIFT_EGRESS_SERVICEENTRY"     : {"id": 33, "description": "Установка egress ServiceEntry в OpenShift"},
        "OPENSHIFT_EGRESS_VIRTUALSERVICE"   : {"id": 34, "description": "Установка egress VirtualService в OpenShift"},
        "OPENSHIFT_EGRESS_ENVOYFILTER"      : {"id": 35, "description": "Установка egress EnvoyFilter в OpenShift"},
        "OPENSHIFT_EGRESS_DSR"              : {"id": 36, "description": "Установка egress DestinationRule в OpenShift"},
        "OPENSHIFT_ISTIO_SECRETS"             : {"id": 37, "description": "Установка istio сертификатов в OpenShift"},
        "OPENSHIFT_DEPLOY_DC"               : {"id": 38, "description": "Установка deploymentConfigurations (не istio)"},
        "OPENSHIFT_DEPLOY_SVC"              : {"id": 39, "description": "Установка Services (не istio)"},
        "OPENSHIFT_DEPLOY_HPA"              : {"id": 40, "description": "Установка HPA (не istio)"},
        "OPENSHIFT_DEPLOY_ROUTE"            : {"id": 41, "description": "Установка Routes (не istio)"},
        "OPENSHIFT_DEPLOY_SECRETS"          : {"id": 42, "description": "Установка Secrets (не istio)"},
        "OPENSHIFT_DEPLOY_CONFIGMAPS"       : {"id": 43, "description": "Установка Configmaps (не istio)"}

    },
    "playbooks_security": {                                                                                          // Сценарий (playbook) для Security job
        "WAS_STOP_SERVER"                  : {"id": 1, "description": "Остановка сервера WebSphere AS"},
        "WAS_FPI_UTIL_LDAP2"                : {"id": 2, "description": "Настройка LDAP на WebSphere AS"},
        "WAS_FPI_UTIL_ADMIN_ROLE"           : {"id": 3, "description": "Настройка административных ролей WebSphere AS"},
        "WAS_FPI_UTIL_LTPA_GENERATE_KEYS"   : {"id": 4, "description": "Генерация LTPA ключей"},
        "WAS_FPI_UTIL_LTPA_EXPORT_KEYS"     : {"id": 5, "description": "Экспорт LTPA ключей WebSphere AS"},
        "WAS_FPI_UTIL_LTPA_CONFIG"          : {"id": 6, "description": "Настройка LTPA хранилища WebSphere AS"},
        "WAS_FPI_UTIL_LTPA_IMPORT_KEYS"     : {"id": 7, "description": "Импорт LTPA ключей в WebSphere AS"},
        "WAS_FPI_UTIL_MODIFY_WMQCF"         : {"id": 8, "description": "Обновление конфигурации WebSphere MQ"},
        "WAS_FPI_UTIL_COPY_FILES"           : {"id": 9, "description": "Копирование файлов на WebSphere AS"},
        "WAS_FPI_UTIL_SSL"                  : {"id": 10, "description": "Настройка SSL WebSphere AS"},
        "WAS_FPI_UTIL_DEL_RES"              : {"id": 11, "description": "Удаление ресурсов WebSphere AS"},
        "WAS_START_SERVER"                 : {"id": 14, "description": "Запуск сервера WebSphere AS"},
        "WMQ_CONFIG"                        : {"id": 15, "description": "Настройка WebSphere MQ"},
        "MIGRATION_COMMON_CONF"             : {"id": 16, "description": "Миграция общих настроек"},
        "OPENSHIFT_CERT_UPDATE"             : {"id": 17, "description": "Массовое обновление секретов"},
        "OPENSHIFT_DEL_RES"                 : {"id": 18, "description": "Удаление ресурсов в openshift"},
        "OPENSHIFT_CHECK_CERTS"             : {"id": 19, "description": "Проверка срока истечения указанных сертификатов"}

    },
    "playbooks_extra": {            // Сценарий (playbook) для Deploy и Security job
        "DEBUG"                     : {"id": 1, "description": "Debug режим"},
        "WAS_FPI_UTIL_CLEARING"     : {"id": 2, "description": "Принудительная остановка задач развертывания на WebSphere AS" },
        "WAS_FPI_UTIL_JOB_CONF"     : {"id": 3, "description": "Перенастройка Jenkins job"},
        "DELETE_LOCK_FILES"         : {"id": 4, "description": "Удалить lock-файлы"},
        "WAS_IGNORE_LOCK"           : {"id": 5, "description": "Игнорировать lock-файлы"},
        "FP_CONF_CHECK"             : {"id": 6, "description": "Проверка конфигурационных файлов приложения" },
        "JOB_LOG_COPY"              : {"id": 7, "description": "Копирование лог-файла выполнения Jenkins job на удаленный сервер"},
        "NGINX_CONF_RELOAD"         : {"id": 8, "description": "Перезапуск сервера nginx"},
        "ANSI_COLOR_DISABLE"        : {"id": 9, "description": "Отключить цветной вывод лог-файлов в консоли Jenkins"},
 },
    "playbooks_service": {                                                                                   // Сценарий (playbook) для Service jop
        "MIGRATION_PPL_DEPLOY"      : {"id": 1, "description": "Миграция библиотек и скриптов пайплайна AD"},
        "MIGRATION_PPL_AT"          : {"id": 2, "description": "Миграция библиотек и скриптов пайплайна AT"},
        "MIGRATION_SUBSYSTEMS"      : {"id": 3, "description": "Миграция файла subsystems.json"},
        "WAS_FPI_UTIL_JOB_CONF"     : {"id": 4, "description": "Перенастройка Jenkins job"}
   },
    "playbooks_custom": {
        "DEFAULT_PLAYBOOKS_ENV"         : {"id": 13,"description": "Запустить сценарии по умолчанию для среды"},
        "DEFAULT_PLAYBOOKS_ENV_FLAG"    : {"id": 14,"description": "Запустить сценарии по умолчанию для среды с отбрасыванием флага"},
        "DEFAULT_PLAYBOOKS_FP"          : {"id": 15,"description": "Запустить сценарии по умолчанию для приложения"},
        "DEFAULT_PLAYBOOKS_FP_FLAG"     : {"id": 16,"description": "Запустить сценарии по умолчанию для приложения с отбрасыванием флага"}
 },
  "marker_success_playbooks"     : ["DB_UPDATE", "NGINX_DEPLOY"],
                                 // Сценарии, при успешном прохождении которых будет создан маркер "ОК" (DEPRECATED!)
 "subsystemSuffixToSectorId": {}                                                                			 // DEPRECATED см. https://<address>/display/BSIDO/subsystems.json
  },
  "dev_test" : {                                                                                			 // Настройки среды "dev_test". Параметры, указанные в данном блоке, будут перекрывать параметры по умолчанию
    "jdk"                 : "JDK_1.7_45_Linux"
    "credentials"{
        "SshKeyCreds"         : "<...>",
        "UserPassCreds"       : "<...>",
        "ansible_vault_id"    : "<...>",
        "openssl_cipher"      : "<...>"                                                   											// Способ шифрования файла _password.conf. Необязательное поле — при его отсутствии по умолчанию используется aes-256-cbc

    },
    "playbooks_default":{                                                                       											// Списки сценариев по умолчанию для среды dev_test
      "default": ["WAS_SMOKE"],
      "marker": ["WAS_SMOKE"]
    },
    "wlVersions"          : ["20572f4cce8", "6b34cf3355b", "e7b57628s8ab"],                     											// Список разрешенных версий скриптов efs_scripts
    "playbooks_service": {                                                                      											// Сценарии для Service job
        "MIGRATION_PPL_DEPLOY"      : {"id": 1, "description": "Миграция библиотек и скриптов пайплайна AD"},
        "WAS_FPI_UTIL_JOB_CONF"     : {"id": 2, "description": "Перенастройка Jenkins job"}
    },
    "fpConfigUrlJobParam": "false",                                                             											// Включение параметров REPOFPCONFIG, REPOFPCONFIGBRANCH
    "fpDistribUrlJobParam": "false",                                                            											// Включение параметров FPFILESERVERURL, FPFILESURI
    "ansiColorDisable":     "false",                                                            											// Отключить использование плагина ansiColor при формировании вывода лог-файлов в консоли Jenkins
    "importErrorRw": "false",                                                                   											// Режим -rw для импорта параметров для обработки ошибок. Имеет два значения: true/false (По умолчанию false). При true режим добавления добавления новых + обновление существующих ошибок, при false режим добавления только новых ошибок которых еще нет в базе.
    "markerName": "devbar",                                                                     											// Название создаваемого маркера
    "jobsUrl": {                                                                                											// Адреса Jenkins jobs для пайплайна Scheduler
      "adJob_dev_test": "https://<jenkins_address>/efs/job/pipeline-fpi-deploy",                											// Адрес Deploy job для стенда dev_test
      "getTicketIJob": "https://<jenkins_address>/efs/job/kit2.0"                               											// Адрес Jenkins job получения тикета на портале тестирования
    },
    "acl": ["<personal_login1>", "<personal_login2>"],                                          											// ACL (access list) для среды "dev_test"
    "enableAcl": "true",                                                                        											// Триггер на проверку acl списка
    "openshift_params": {                                                                       											// Параметры для работы с удаленным Jenkins job развертывания приложения в контейнере
      "jobUrl": "https://<jenkins_address>/efs/job....",                                        											// Адрес Jenkins job, развертывающего приложения в контейнере
      "jobParams": {                                                                            											// Дополнительные параметры запуска Jenkins job (сделано для пилота, для возможности быстро экспериментировать
                                                                                                											// без изменения кода пайплайна)
        "p1": "v1",
        "p2": "v2"
     },
    "envNotification": "true",                                                                  											// Включение баннера для оповещения о том, на какой среде запускается сборка, и требующего подтверждения (EDOIN-2989)
    "envNotificationTimeout": "3",                                                              											// Тайм-аут для падания Jenkins job, если пользователь не подтвердил сборку, единица = минута
    "omPostUrl": "http://<ouiefs_address>/om-service/create",                                   											// Указание адреса для отправки данных на сервер объективного мониторинга. Указано значение по умолчанию.
                                                                                                											// Добавление данного параметра для стенда активирует механизм отправки данных. По умолчанию данные не отправляются.
    "omStartTypeJob": "manual"                                                                  											// Необязательный параметр для ручного запуска AD Jenkins job (в случае активации "postUrlOM").
                                                                                                											// При запуске Jenkins job через scheduler или другbv Jenkins job необходимо выставить значение "auto"

 "dev" : {
    "scriptsCustom": {                                                                          											// Для использования репы скриптов, отличной от используемой по умолчанию. Только если ENVIR начинается с dev или mmv.
                                                                                                											// В дополнение см. параметр Job-ы NO_SCRIPTSCUSTOM
                                                                                                											// Учитывается для AD, SPO и Security Jenkins job
     "gitSshUrlFull": "ssh://<bitbucket_adress>/ci00428440/CI00380023_efs_scripts.git",
      "gitCreds": "<...>",
      "gitRepoName": "ci00380023_efs_scripts"
    }
},

/* [...] */

}
```

#### Переопределение конфигураций в сервисном environment.json

В Service job существует возможность менять конфигурации из сервисного **_environment.json_** напрямую из настроек Jenkins job.

Для этого необходимо в настройках Jenkins job в секции **Properties content** указать значения переменных следующим образом:

:::{note}
В настройках Service job существует возможность переопределять любой параметр из _сервисного_ файла **_environments.json_**, например:
+ задать путь артефактов common/migration в Nexus;
+ определить параметр для авторизации в Nexus;
+ определить список нескольких репозиториев Nexus с артефактами (подробнее см. [инструкцию](../CDJE-nexus/R1.3-nexus3-support.md)).
  :::

Поле **Properties Content** настроек Service job:
```
installer.common.nexus_host=http://host
installer.migration.nexus_host=http://host2
nexusMavenMetadataAuth=true
mavenArtifactsUrls: ['https://some-host1/repository/repoName/', 'https://some-host2/repository/repoName/', https://some-host3/repository/repoName/']
```

:::{important}
Следует учитывать, что в первую очередь параметры будут переопределяться по стандартному процессу.
То есть: сперва будут браться параметры из секции `default` сервисного файла — после чего они будут перезаписываться параметрами из секции стенда (`ift/prom/psi`) — и наконец они будут переопределяться параметрами из **Properties content**.
:::

#### _passwords.conf
:::{warning}
Начиная с версии 1.7.3 Platform V DevOps Tools (DOT) файл _passwords.conf признан устаревшим. Вместо него используйте файл
pipeline_vault.conf/environment_vault.conf, см. [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md).
:::
Для работы с **Deploy job** файл **_passwords.conf_** должен быть зашифрован.

Данный файл выступает в роли хранилища секретных параметров, таких как пароли от шлюзов, баз данных, WAS и OSE секреты,
и является заменой или дополнением к файлу common репозитория — **_secret.yml_**. Файл *_passwords.conf* на стенде
хранится в формате OpenSSL и шифруется с сервера / рабочей машины, на котором установлен OpenSSL. На стенде для
зашифровки и расшифровки используется утилита Jenkins Secret Text. После миграции common (с помощью Service job) данный
файл мигрируется на стенд в НЕЗАШИФРОВАННОМ виде.

Для использования произвольного ID Credentials для расшифровки файла **passwords.yml** необходимо также произвести
донастройку файла ***environment.json*** **сommon** репозитория стенда. В частности, перенести блок `credentials` в
секцию среды и сменить значение у ключа `openshiftOpsPasswordsCred`.
> **Например:**
> + было: `"openshiftOpsPasswordsCred": "oldCredId"`
> + стало: `"openshiftOpsPasswordsCred": "newCredId"`

1. Зашифровать файл:

   `openssl enc -aes-256-cbc -md md5 -salt -in _passwords_d.conf -out _passwords.conf`

   Обратите внимание на то, что необходимо переименовать исходный файл с ***_passwords.conf*** на ***_passwords__d.conf***. Это необходимо сделать из-за того, что результатом выполнения команды `openssl` не может быть тот же файл, что был получен на входе.
2. Расшифровать файл:

   `openssl enc -aes-256-cbc -md md5 -salt -in _passwords.conf -out _passwords_d.conf -d`

### Параметры настройки компонента Delivery Tools (DTDS)

Параметры настройки Jenkins job перечислены в разделе [Использование приложения](instructions.md). Другие параметры для настройки Jenkins job, доступные оператору, отсутствуют.
