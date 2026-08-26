# Управление адресами хранилища артефактов Nexus

## Описание

В качестве источника артефактов развертывания (пользовательских приложений) и служебных артефактов (дистрибутива шаблонов
глобальных параметров — common дистрибутив и дистрибутив migration, содержащий исполняемые _.jar_
компоненты для функциональности Jenkins job) в job **DevOps Tools** используется хранилище артефактов Nexus.

В общем случае, адрес Nexus до артефакта вычисляется следующим образом:

`https://host:8000/<path>/repositoryId/groupId/artifactId/version` 

Где:
* `https://host:8000/` — хост Nexus. 
  > **`Обратите внимание`**, что в некоторых случаях, хост может принимать
    следующие значения (например, в сегменте segment1): https://host:port/somePath
* `path` — директория в Nexus. Для разных сегментов принимает разное значение. 
  > Например, для segment2: nexus/content/repository, а для segment1: repository
* `repositoryId` — идентификатор репозитория Nexus.
* `groupId` — идентификатор группы конкретного артефакта.
* `artifactId` — идентификатор наименования конкретного артефакта.
* `version` — версия конкретного артефакта.

> **`Важно!`** На текущий момент необходимо, чтобы все служебные артефакты (про служебные артефакты см. выше) располагались в рамках одного _repositoryId_ .

Для разных Jenkins job **DevOps Tools** конфигурация несколько отличается.

## Настройка Service Job

Service job работает на основе конфигураций по умолчанию, доступных на редактирование в рамках конкретной инсталляции (см. [Конфигурирование Service job в мультиреференсной инсталляции](../CDJE-service-job/R1.1-service-job-setup-for-multireference-installations.md)).
Управление адресами Nexus в данном случае может быть выполнено как в конфигурационных файлах (см. ссылку выше), так и на уровне настроек Jenkins job.

Для управления адресами Nexus можно использовать следующие настройки Jenkins job (раздел **Properties Content**):
* NEXUS_HOST=адрес до Nexus (см. первый пункт формулы);
* NEXUS_PATH_TO_ARTIFACT=`path` ;
* NEXUS_REPO=`repositoryId` .

Для дистрибутива common:
* COMMON_GROUP_ID=`groupId common` ;
* COMMON_ARTIFACT_ID=`artifactId common` ;
* COMMON_ARTIFACT_VERSION_MASK=маска версии дистрибутива common.

Для дистрибутива migration:
* MIGRATION_GROUP_ID=`groupId migration` ;
* MIGRATION_ARTIFACT_ID=`artifactId migration` ;
* MIGRATION_VERSION=Конкретная версия дистрибутива migration.

## Настройка Deploy job

Deploy job работает на основе конфигураций, прописанных на конкретном стенде в файлах _subsystems.json_ и _environment.json_.
Управление адресами Nexus в данном случае может быть выполнено как в конфигурационных файлах, так и на уровне настроек Jenkins job.

Для управления адресами Nexus можно использовать следующие настройки Jenkins job (раздел **Properties Content**):
* NEXUS_HOST=адрес до Nexus (см. первый пункт формулы);
* NEXUS_PATH_TO_ARTIFACT=`path` ;
* NEXUS_REPO=`repositoryId` .

Для управления адресами через конфигурационные файлы в _**environment.json**_ следует изменять значения следующих переменных:

```json
{ 
 "nexus_host"         : "адрес до Nexus (см. первый пункт формулы)",
 "nexusPathToArtifact": "path",
 "nexus_repo"         : "repositoryId",
 /* ... */
 "installer": {
    "common": {
        "groupId"   : "groupId common",
        "artifactId": "artifactId common",
        "version"   : "Маска версии дистрибутива common",
        "classifier": "distrib",
        "packaging" : "zip"
    },
    "migration": {
        "groupId"   : "groupId migration",
        "artifactId": "artifactId migration",
        "version"   : "Конкретная версия дистрибутива migration",
        "classifier": "distrib",
        "packaging" : "zip"
    }
 }
}
```

Для управления адресами источников функциональных приложений следует использовать файл _**subsystems.json**_ : 

```json
{ 
 // Для всех приложений
 "nexus_host"         : "адрес до Nexus (см. первый пункт формулы)",
 "nexusPathToArtifact": "path",
 "nexus_repo"         : "repositoryId",
 "groupId"            : "groupId",
 /* ... */
 "EXAMPLE_FP": {
    // Для конкретного приложения
    "nexus_host"         : "адрес до Nexus (см. первый пункт формулы)",
    "nexusPathToArtifact": "path",
    "groupId"            : "groupId",
    "nexus_repo"         : "repositoryId",
    "artifactId"         : "CI000001_AS_EXAMPLE_FP",
    "versionFilter"       : "D-01"
    }
}
```

Если необходимо указать groupId со вложенной структурой, следует делать это через `.` , например: `someDir.someDir2.someDir3` .
