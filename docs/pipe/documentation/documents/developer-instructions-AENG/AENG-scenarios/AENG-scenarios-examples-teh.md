# Технические шаги

Данные примеры представляют собой готовые bash-скрипты и сценарии для выполнения конкретных технических задач.

## Кодирование/декодирование

### Кодирование файла в OpenSSL

Шаг для импорта: `./commonSteps/decoding/sslEncode.json`.
Содержит следующие параметры:

| Параметр | Назначение                     |
|----------|--------------------------------|
| file     | Файл, который необходимо кодировать.     |
| pass     | Пароль для кодировки файла. |

Пример использования:

```json
    "steps": [
      {
        "import": "./commonSteps/decoding/sslEncode.json",
        "vars": {
            "file": "${gitUrl}",
            "pass": "${gitPass}"
        }
      }
    ]
```

### Декодирование файла в OpenSSL

Шаг для импорта: `./commonSteps/decoding/sslDecode.json`.
Содержит следующие параметры:

| Параметр | Назначение                      |
|----------|---------------------------------|
| file     | Файл, который необходимо кодировать.      |
| pass     | Пароль для кодировки файла.  |

Пример использования:

```json
    "steps": [
      {
        "import": "./commonSteps/decoding/sslDecode.json",
        "vars": {
            "file": "${gitUrl}",
            "pass": "${gitPass}"
        }
      }
    ]
```

### Кодирование файла в Vault

Шаг для импорта: `./commonSteps/decoding/vaultEncode.json`.
Содержит следующие параметры:

| Параметр | Назначение                     |
|----------|--------------------------------|
| file     | Файл, который необходимо кодировать.     |
| pass     | Пароль для кодировки файла. |

Пример использования:

```json
    "steps": [
      {
        "import": "./commonSteps/decoding/vaultEncode.json",
        "vars": {
            "file": "${gitUrl}",
            "pass": "${gitPass}"
        }
      }
    ]
```

### Декодирование файла в Vault

Шаг для импорта: `./commonSteps/decoding/vaultDecode.json`.
Содержит следующие параметры:

| Параметр | Назначение                      |
|----------|---------------------------------|
| file     | Файл, который необходимо кодировать.      |
| pass     | Пароль для кодировки файла.  |

Пример использования:

```json
    "steps": [
      {
        "import": "./commonSteps/decoding/vaultDecode.json",
        "vars": {
            "file": "${gitUrl}",
            "pass": "${gitPass}"
        }
      }
    ]
```

## Создание, получение, обновление, удаление секретов HashiCorp

Путь до скрипта: `./commonScripts/hashiCorp/hashiCorp.sh`.

| Параметр       | Назначение                                                                 |
|----------------|----------------------------------------------------------------------------|
| `url`	         | Название хоста и порт                                                      |
| `token`        | Ключ подключения к HashiCorp                                               |
| `roleId`       | Авторизация через AppRole                                                  |
| `secretId`     | Авторизация через AppRole                                                  |
| `action` 		    | Действие (`put`, `get`, `update`, `delete`)                                        |
| `path`		       | Путь к хранилищу секретов                                                  |
| `credName` 	   | Имя секрета                                                                |
| `namespace`    | Пространство имен                                                          |
| `data`         | Данные загружаемые в хранилище                                             |
| `dataPath`     | Директория или данные в виде файла конфигурации (properties, YAML)         |
| `secretPath`   | Название файла в который будут сохранены секреты (CONF, YAML)              |
| `notFoundError` | Сгенерировать ошибку, если указанный секрет отсутствует (по умолчанию `false`) |
| `secretPass`   | Ключ шифрования файла, используемый при сохранении секрета в файл          |
| `encodeType`   | Тип шифрования, используемый при сохранении секрета в файл                 |

Примеры использования:

`Action` типа `put` или `update`. Добавить секрет `credName` с данными `key: value` и данными из файла/директории `dataPath`.
`put` - перезаписывает секрет, `update` - дополняет его.
```yaml
steps:
    import: ./commonSteps/hashiCorp/hashiCorp.json
    vars:
        action: put
        credName: ${credName}
        path: ${path}
        url: ${url}
        dataPath: ${dataPath}
        data:
            key: value
```

Action типа `get`. Получить данные секрета `credName`. Для сохранения в файл, укажите необязательный параметр `secretPath`.
```yaml
steps:
    import: ./commonSteps/hashiCorp/hashiCorp.json
    vars:
        action: get
        credName: ${credName}
        path: ${path}
        url: ${url}
        secretPath: ${secretPath}
        encodeType: vault
        notFoundError: true
        secretPass: ${secretPass}
```

Action типа `delete`. Удалить секрет `credName`.
```yaml
steps:
    import: ./commonSteps/hashiCorp/hashiCorp.json
    vars:
        action: delete
        credName: ${credName}
        path: ${path}
        url: ${url}
```

## Работа с файлами параметров

### Редактирование параметра в yaml/properties/conf-файл

Путь до скрипта: `./commonScripts/files/edit/merge.sh`.

| Список параметров (в порядке указания)     				|
|-----------------------------------------------------------|
| 1. Путь до файла-источника параметров (conf по-умолчанию)  	|
| 2. Пути до целевых файлов, через запятые 					|
| 3. Тип редактируемых файлов (conf, yaml, json) 				|
| 4. Пароль для файла-источника (не обязателен)				|
| 5. Пароль для целевых файлов (не обязателен) 				|
| 6. Тип шифрования файла-источника (OpenSSL, Vault) - необязательный параметр |
| 7. Тип шифрования целевых файлов (OpenSSL, Vault) - необязательный параметр  |
| 8. Строковая метка "файл расшифрован" варианта с зашифровкой |
| 9. Путь до файла параметров, если изменен (installer.\*)		|
| 10. Тип файла-источника (если отличный от conf) 				|
| 11. Режим (по-умолчанию режим "редактирование")				|

Имеется возможность указать как именованные параметры, так и в виде упорядоченного списка.

При передаче параметров в виде списка необходимо строго соблюдать их порядковый номер. Например, если требуется оставить пустые значения между третьим и десятым параметрами, то необходимо обозначить пропущенные параметры одинарными кавычками:

```
./commonScripts/files/edit/merge.sh src.conf distrib.yaml,my.yaml yaml '' '' '' '' '' '' conf
```
Пример с именованными параметрами:
```
./commonScripts/files/edit/merge.sh --source '${file.source}' --dest '${file.dest}' --destType '${type.dest}'
```

Для файлов conf и yaml по умолчанию проставляются/меняются значения лишь для тех переменных, которые есть и в источнике, и в целевых файлах. Для json все переменные, указанные в источнике, добавляются в целевые файлы.

Однако есть возможность указать режим. Доступные режимы:

- **edit** — базовый режим редактирования (вносит данные лишь при совпадении ключей);
- **add** — в этом режиме в целевые файлы вносятся переменные, которые есть в источнике;
- **remove** — указанные в источнике параметры удаляются из целевых файлов;
- **comment** — если параметр в источнике закомментирован и значение у него отсутствует или совпадает со значением в целевом файле, такие параметры будут закомментированы и в целевых файлах;
- **uncomment** — аналогичен предыдущему, но для раскомментирования (так же работает лишь при совпадении или отсутствии значений в источнике);
- **extended** — режим, в котором перед ключом можно указать `+`/`-`/`+#`/`-#` для добавления/удаления/комментирования/раскомментирования соответственно (в остальных случаях работает как режим **edit**).

## Шаблонизация

Шаг для импорта: `./commonSteps/templatinf/bashtemplating.json`.

Параметры можете узнать, вызвав у скрипта -h или вызвав скрипт без параметров.

## Работа с системами контроля версий

### Git clone (скачать файлы из репозитория)

Шаг для импорта: `./commonSteps/vsc/clone.json`.
Содержит следующие параметры:

| Параметр | Назначение                                                                                                       |
|----------|------------------------------------------------------------------------------------------------------------------|
| url      | Репозиторий, из которого производится загрузка.                                                                  |
| user     | Логин, под которым загружается репозиторий.                                                               |
| pass     | Пароль от учетной записи пользователя.                                                                                          |
| folder   | Директория, в которую выгружается репозиторий (если не указать, будет создана директория по имени загружаемого репозитория). |
| branch   | Имя ветки, если нужно переключиться на ветку, отличную от master.                                                       |

Пример использования:

```json
    "steps": [
      {
        "import": "./commonSteps/vcs/clone.json",
        "vars": {
            "url": "${gitUrl}",
            "user": "${gitUser}",
            "pass": "${gitPass}",
            "folder": "common"
        }
      }
    ]
```

### Git commit+push (отправить файлы/изменения в репозиторий)

Шаг для импорта: `./commonSteps/vsc/push.json`.
Содержит следующие параметры:

| Параметр | Назначение                                                                |
|----------|---------------------------------------------------------------------------|
| folder   |  Директория, в которой определяются и вносятся изменения.                 |
| branch   | Ветка, на которую можно переключиться перед запуском push.            |
| msg      | Комментарий к коммиту (если не указать, будет прописан текст по умолчанию). |

Пример использования:

```json
    "steps": [
      {
        "import": "./commonSteps/vcs/push.json",
        "vars": {
            "branch": "${branch}",
            "folder": "toGit"
        }
      }
    ]
```

### Создание ветки в Git

Шаг для импорта: `./commonSteps/vsc/createBranch.json`.
Содержит следующие параметры:

| Параметр | Назначение                                                                  |
|----------|-----------------------------------------------------------------------------|
| folder   | Временная папка в рабочей директории, куда будет клонирован репозиторий.   |
| branch   | Имя создаваемой ветки.                                                      |
| is_empty | Создание пустой ветки, имеет 2 значения: empty и not_empty (если не указать, то по умолчанию будет not_empty).  |                                                  |
| url      | Репозиторий, из которого производится загрузка (необязателен, загружается только при указании этого параметра).                                                                   |
| user     | Логин, под которым загружается репозиторий (необязателен, указывается при указании параметра url).                                                               |
| pass     | Пароль пользователя (необязателен, указывается при указании параметра url).                                                                                          |                                            |

Пример использования:

```json
    "steps": [
      {
        "import": "./commonSteps/vcs/createBranch.json",
        "vars": {
            "url": "${url}",
            "user": "${user}",
            "pass": "${pass}"
            "branch": "${branch}",
            "folder": "tmp",
            "is_empy": "empty"
        }
      }
    ]
```

## Работа с Bitbucket/Stash

### Создание нового репозитория (и инициализирующий коммит)

Для выполнения данного шага необходимо вызвать скрипт: `./commonScripts/dk/createBitbucketRepo/createRepo.sh`.

В данном скрипте используются именованные параметры:
`--user Bitbucket // логин,авторизации в Bitbucket`
`--pass Bitbucket // пароль, авторизации в Bitbucket`
`--bitbucketURL // адрес Bitbucket`
`--bitbucketProject // адрес проекта Bitbucket`
`--bitbucketRepo // репозиторий Bitbucket`
`--create // флаг создания (true/false)`

Пример запуска:
```sh
./commonScripts/dk/createBitbucketRepo/createRepo.sh --user '<...>-CD001' --pass 'YourPass'
--bitbucketURL '<domain-example>' --bitbucketProject 'DEVOPSEFSSANDBOX_TEST_KD'  --bitbucketRepo
'TEST1'
--create true --CE "CE" --SUBDIVISION "SUBDIVISION" --CHANNEL "CHANNEL" --NAME "NAME" --ENVIR "ENVIR"
```

***
> DEPRECATED: Ниже описан устаревший пример. Оставлен на время перехода.

Шаг для импорта: `./commonSteps/stash/repoCreate.json`. Содержит следующие параметры:

| Параметр | Назначение                                                       |
|----------|------------------------------------------------------------------|
| url      | адрес Stash                                                      |
| user     | логин Stash, из-под которого будет создаваться репозиторий |
| pass     | пароль этого пользователя                                        |
| project  | проект в Stash, где планируется создать репозиторий              |
| name     | имя создаваемого репозитория                                     |
| prefix   | префикс к имени создаваемого репозитория                         |
| postfix  | суффикс к имени создаваемого репозитория                         |

Пример использования:

```json
"steps": [
    {
    "import": "./commonSteps/stash/repoCreate.json",
    "vars": {
        "url": "${stashUrl}",
        "user": "${stashUser}",
        "pass": "${stashPass}",
        "project": "${prj}",
        "name": "ci00308500_common_mmv",
    }
    }
]
```
***

### Удаление репозитория

Для выполнения данного шага необходимо вызвать скрипт: `./commonScripts/dk/removeScripts/removeBitbucketRepo.sh`.

В данном скрипте используются именованные параметры:

`--user Bitbucket // логин,авторизации в Bitbucket`
`--pass Bitbucket // пароль, авторизации в Bitbucket`
`--bitbucketURL // адрес Bitbucket`
`--bitbucketProject // адрес проекта Bitbucket`
`--bitbucketRepo // репозиторий Bitbucket`

Пример запуска:

```sh
./commonScripts/dk/removeScripts/removeBitbucketRepo.sh --user '<...>-CD001' --pass
'YourPass' --bitbucketURL '<domain-example>' --bitbucketProject 'DEVOPSEFSSANDBOX_TEST_KD'
--bitbucketRepo 'TEST1'
```
***

> DEPRECATED: Ниже описан устаревший пример. Оставлен на время перехода.

Шаг для импорта: `./commonSteps/stash/repoDel.json`. Параметры полностью аналогичны предыдущему пункту (его второй, части).

Под новый вариант скрипта пока нет.

***

### Создание проекта

Для выполнения данного шага необходимо вызвать скрипт: `./commonScripts/dk/createBitbucketProject/createProject.sh`.

В данном скрипте используются именованные параметры:

`--user Bitbucket // логин,авторизации в Bitbucket`
`--pass Bitbucket // пароль, авторизации в Bitbucket`
`--bitbucketURL // адрес Bitbucket`
`--bitbucketProject // адрес проекта Bitbucket`
`--create // флаг создания (true/false)`

Пример запуска:

```sh
./commonScripts/dk/createBitbucketProject/createProject.sh --user '<...>-CD001' --pass
'YourPass' --bitbucketURL '<domain-example>' --bitbucketProject 'DEVOPSEFSSANDBOX_TEST_KD'
--create
true
```

### Удаление проекта

Для выполнения данного шага необходимо вызвать скрипт: `./commonScripts/dk/removeScripts/removeBitbucketProject.sh`.

В данном скрипте используются именованные параметры:

`--user Bitbucket // логин,авторизации в Bitbucket`
`--pass Bitbucket // пароль, авторизации в Bitbucket`
`--bitbucketURL // адрес Bitbucket`
`--bitbucketProject // адрес проекта Bitbucket`

Пример запуска:

```sh
./commonScripts/dk/removeScripts/removeBitbucketProject.sh --user '<...>-CD001' --pass
'YourPass' --bitbucketURL '<domain-examlple>' --bitbucketProject 'DEVOPSEFSSANDBOX_TEST_KD'
```

### Создание SSH-ключа в Bitbucket

Для создания нового ключа необходимо вызвать скрипт: `./commonScripts/dk/createBitbucketSSHCred/generateSSHKey.sh` .
Для его загрузки в Bitbucket запустите скрипт: `./commonScripts/dk/createBitbucketSSHCred/uploadSSHKey.sh`.

Параметры, использующиеся в скрипте generateSSHKey.sh:

`--jenkinsProject Jenkins project for label`

Параметры, использующиеся в скрипте uploadSSHKey.sh:

`--user Bitbucket // логин,авторизации в Bitbucket`
`--pass Bitbucket // пароль, авторизации в Bitbucket`
`--bitbucketURL // адрес Bitbucket`
`--create флаг // создания (true/false)`

### Создание pull request

Шаг для импорта: `./commonSteps/stash/createPR.json`.
Содержит следующие параметры:

| Параметр     | Назначение                                       |
|--------------|--------------------------------------------------|
| url          | Адрес Bitbucket (строго без указания протокола). |
| user         | Логин для подключения к Bitbucket.        |
| pass         | Пароль для подключения к Bitbucket.              |
| project      | Проектная область, в которой создается PR         |
| repo         | Репозиторий, для которого создается PR            |
| fromBranch   | Ветка, из которой делается запрос слияния        |
| toBranch     | Ветка, в которую делается запрос слияния         |
| title        | Заголовок создаваемого запроса                   |
| description  | Описание создаваемого запроса                    |

Пример использования:

```json
    "steps": [
      {
        "import": "./commonSteps/stash/createPR.json",
        "vars": {
            "url": "${gitUrl}",
            "user": "${gitUser}",
            "pass": "${gitPass}",
            "project": "${project}",
            "repo": "${repo}",
            "fromBranch": "${branch}",
            "toBranch": "${branch2}",
            "title": "${title}",
            "description": "${text}"
        }
      }
    ]
```

## Запуск Ansible

В данном примере описан стандартный способ вызова playbook:

```
ansible-playbook ${playbook} -i ${inventory}
```

Обратите внимание, что **playbook** (путь к playbook) и **inventory** (путь к inventory) — это переменные, а значит они должны быть инициализированы и переданы одним из доступных способов, подробнее об этом можно прочитать в разделе ["Разработка пользовательских сценариев. Базовая инструкция"](AENG-developer-guide_scenarios.md) → "Параметризация и шаблонизация сценария".

## Запуск SQL-скрипта

Для запуска файла скриптов **SQL** можно использовать следующую команду:

```
echo exit | sqlplus ${user}/${pass}@${connectionString} @${scriptPath}
```
, где `connectionString` обычно имеет следующий вид: `host:port/SID`.

## Наполнение common-репозитория

Для первичного наполнения common-репозитория необходимо вызвать скрипт: `./commonScripts/dk/fillRepos/fillCommonRepo.sh`.

Именованные параметры для данного скрипта:

`--user Jenkins // логин`
`--pass Jenkins // пароль`
`--jenkinsURL // адрес Jenkins`
`--jenkinsProject // название проекта`
`--create // флаг создания true/false`

Параметры секрета:

`--jenkinsCredId // имя секрета`
`--jenkinsCredSecretText // секрет`
`--jenkinsCredDescription // описание секрета`

## Работа с Jenkins

### Создание Jenkins Credentials

Для создания Jenkins credentials вида secretText необходимо вызвать скрипт: `./commonScripts/dk/createJenkinsCreds/createSecretTextCreds.sh`.

Именованные параметры для данного скрипта:

`--user // (Jenkins логин)`
`--pass // (Jenkins пароль)`
`--jenkinsURL // адрес Jenkins`
`--jenkinsProject // название проекта`
`--create // флаг создания true/false`

Параметры секрета:

`--jenkinsC1edId // имя секрета`
`--jenkinsCredSecretText // секрет`
`--jenkinsCredDescription // описание секрета`

Пример запуска:

```sh
./commonScripts/dk/createJenkinsCreds/createSecretTextCreds.sh --user 'YourLogin' --pass
'' --jenkinsURL 'https://<jenkins.domain>/<...>' --jenkinsProject
'BSIDO/job/services/job/SOME_SPECIFIC_NAME' --jenkinsCredId 'infraS' --jenkinsCredSecretText 'SecretKey' --jenkinsCredDescription 'DeployKey' --create true
```

Для создания credentials вида SSH необходимо вызвать скрипт: `./commonScripts/dk/createJenkinsCreds/createSSHCreds.sh`.

Именованные параметры для данного скрипта:

`--user // (Jenkins логин)`
`--pass // (Jenkins пароль)`
`--jenkinsURL // адрес Jenkins`
`--jenkinsProject // название проекта`
`--create // флаг создания true/false`

Параметры секрета:

`--jenkinsCredId // Jenkins имя секрета`
`--jenkinsCredName // username секрета`
`--jenkinsCredDescription // описание секрета`
`--credsPath // путь до секрета`

Пример запуска:

```sh
./commonScripts/dk/createJenkinsCreds/createJob.sh --user '<...>-CD001' --pass ''
--jenkinsURL 'https://<...>/<...>' --jenkinsProject 'BSIDO/job/services/job/SOME_SPECIFIC_NAME'
--jenkinsCredId 'infraS' --jenkinsCredDescription 'DeployKey' --jenkinsPassPhrase 'passPhraze' --jenkinsPrivateKey 'private key' --create true
```

Для создания credentials вида UserPass необходимо вызвать скрипт: `./commonScripts/dk/createJenkinsCreds/createUserPassCreds.sh`.

Именованные параметры для данного скрипта:

`--user // (Jenkins логин)`
`--pass // (Jenkins пароль)`
`--jenkinsURL // адрес Jenkins`
`--jenkinsProject // название проекта`

Параметры секрета:

`--jenkinsCredId // Jenkins имя секрета`
`--jenkinsCredUsername // usernaame секрета`
`--jenkinsCredPass // password секрета`
`--jenkinsCredDescription // описание секрета`

Пример запуска:
```sh
./commonScripts/dk/createJenkinsCreds/createUserPassCreds.sh --user '<...>-CD001' --pass
'YourPass' --jenkinsURL 'https://jenkins.domain/<...>' --jenkinsProject
'BSIDO/job/services/job/SOME_SPECIFIC_NAME' --jenkinsCredId 'infraS'  --jenkinsCredUsername 'infraS' --jenkinsCredPass 'SecretKey' --jenkinsCredDescription 'DeployKey'
```

### Создание Jenkins Folder

Для выполнения данного шага необходимо вызвать скрипт: `./commonScripts/dk/createJenkinsJob/createJob.sh`.

Именованные параметры для данного скрипта:

`--user // (Jenkins логин)`
`--pass // (Jenkins пароль)`
`--jenkinsURL // адрес Jenkins`
`--jenkinsProject // название проекта`
`--jenkinsFolderName // имя папки`
`--create // флаг создания true/false`

Пример запуска:

```sh
./commonScripts/dk/createJenkinsJob/createJob.sh --user '<...>-CD001' --pass 'YourPass'
--jenkinsURL 'https://<jenkins.domain>/<...>' --jenkinsProject 'job/BSIDO/job/services'
--jenkinsFolderName
'SOME_SPECIFIC_NAME' --create true
```

### Создание Jenkins Job

Для выполнения данного шага необходимо вызвать скрипт: `./commonScripts/dk/createJenkinsFolder/createFolder.sh`.

Именованные параметры для данного скрипта:

`--user // (Jenkins логин)`
`--pass // (Jenkins пароль)`
`--jenkinsURL // адрес Jenkins`
`--jenkinsProject // название проекта`
`--jenkinsJobName // имя Jenkins job`
`--create // флаг создания true/false`

Параметры Job:

`--JobPropertyContent // Properties Content`
`--JobDescription // описание Job`
`--JobGitSCMUrl // адрес SCM`
`--JobGitSCMCredID // SCM секрет ID`
`--JobGitSCMScriptPath // SCM путь до файла скрипта`

Пример запуска:

```sh
./commonScripts/dk/createJenkinsFolder/createFolder.sh --user 'YourLogin' --pass 'YourPass' --jenkinsURL 'https://host-name/efs' --jenkinsProject 'BSIDO/job/services/job/SOME_SPECIFIC_NAME' --jenkinsJobName 'Service' --create true --JobPropertyContent "ENVIR=psi
CHANNEL=ukofl
CONFIG_DIR_LIST=core/b1:b1,core/b2:b2,core/b3:b3,core/si1:si1,core/si2:si2,core/g1:g1,efk/b1:b1,efk/si1:si1,log/b1:b1
REPO_MULTI_PROJECT=true
NODE=masterLin" --JobDescription 'Service job' --JobGitSCMUrl "ssh://git@<host>:<port>pipeline.git" --JobGitSCMCredID "Login_ssh" --JobGitSCMBranch "*/service" --JobGitSCMScriptPath "deploy-fpi-service.groovy"
```

### Изменение конфигурации пайплайна Libraries в Jenkins Folder

Для выполнения данного шага необходимо вызвать скрипт: `./commonScripts/dk/reConfigLibraries/reConfigLibraries.sh`.

Именованные параметры для данного скрипта:

`--user // Jenkins логин`
`--pass // Jenkins пароль`
`--jenkinsURL // Jenkins адрес`
`--jenkinsProject // название проекта`
`--jenkinsFolderName // имя папки`
`--jenkinsJobName // имя Jenkins job`
`--reConfigFolder // флаг реконфигурации папки(true/false)`
`--reConfigJob // флаг реконфигурации Jenkins job (true/false)`

Параметры Libraries:

`--oldName // старое имя пайплайна Libraries`
`--newName // новое имя пайплайна Libraries`
`--oldVersion // старый параметр Default version`
`--newVersion // новый параметр Default version`
`--oldPatch // старый параметр Library Path`
`--newPatch // новый параметр Library Path`
`--oldScmRep // старый параметр Source Code Management Project Repository`
`--newScmRep // новый параметр Source Code Management Project Repository`
`--oldCredScm // старый параметр Source Code Management Credentials`
`--newCredScm // новый параметр Source Code Management Credentials`

Параметры для Jenkins Folder:

`--oldValue // старое значение которое необходимо заменить`
`--newValue // новое значение`
`--additionValue // дополнительный критерий поиска для этого параметра`

Параметры Jenkins Job:

`--oldBranch // старый branch в Jenkins job`
`--newBranch // новый branch в Jenkins job`
`--oldBranchScm // старый branch в мультистроке`
`--newBranchScm // новый branch в мультистроке`

Пример запуска:

```sh
sh reConfigLibraries.sh --user '<...>-sa-efsCD001' --pass 'YourPass' --jenkinsURL
'https://<jenkins.domain>/<...>' --jenkinsProject 'BSIDO/services/SOME_SPECIFIC_NAME'
--jenkinsFolderName
'Service' --jenkinsJobName 'TestJob' --reConfigFolder true --reConfigJob true
 --oldName 'name1' --newName 'name2' --oldVersion 'dev' --newVersion 'master' --oldPatch '/path/to/file/' --newPatch '/path1/to1/file1/' --oldScmRep 'ssh://git@addr:port/prj/name.git' --newScmRep 'ssh://git@addr1:port1/prj1/name1.git' --oldCredScm 'secret' --newCredScm 'secret1'
 --oldBranch 'dev' --newBranch 'master' --oldBranchScm 'dev' --newBranchScm 'master' --oldValue 'myjobinstaller' --newValue 'myjobpipeline' --additionValue 'description'
```
