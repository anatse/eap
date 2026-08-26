# Расширение контекста Jenkins Property Content через конфигурации в common-репозитории

> Доступно начиная с релиза Platform V DevOps Tools (DOT) 1.7.3, для Job: Service, Deploy, ELK, SPO, Security.

## Описание

Данное решение предназначено для переноса точки управления частью настроек из Jenkins Properties Content в common-репозиторий среды. 
Такой подход позволяет произвести настройки в Git-репозитории, а не выполнять перенастройку непосредственно в Jenkins Job, 
который зачастую недоступен для редактирования по ролевой модели. 

Для использования обязательно требуется обновить скрипты запуска пайплайна через сервисную Jenkins Job:
```properties
SERVICE_VERSION: service
ARTIFACT: PIPELINE
ARTIFACT_VERSION: Версия Platform V DevOps Tools (DOT) 1.7.3
PARAMS:
    MIGRATION_DEPLOY_SCRIPTS: true
```

## Настройка

В настройках Jenkins job (Properties Content) вводится новый параметр `JOB_PROPERTIES_FILES`.

В значении параметра через запятую указывается список масок путей и имен файлов относительно корня репозитория общих стендозависимых параметров, например:
```properties
JOB_PROPERTIES_FILES=deploy-job.conf,common-job.properties
```
Если параметр указан, выполняется чтение настроек из найденных по маскам файлов, при совпадении имен параметров приоритет имеет последнее прочитанное из файла значение параметра.

Файлы должны иметь формат Java properties (расширение `.conf` или `.properties`).

Файлы читаются в том порядке, в котором они перечислены в `JOB_PROPERTIES_FILES`, слева направо. Если для маски найдено несколько файлов, они сортируются по имени и также читаются последовательно.

В файлы нельзя выносить параметры, которые требуются для запуска Jenkins job, например параметры репозитория с общими стендозависимыми параметрами.

## Пример работы

Расположим в корне common-репозитория следующий файл:

JenkinsProperties.conf
```properties
CONFIG_DIR_LIST=b1,b2,b3
```

В настройках Jenkins Job укажем путь до файла в common репозитории
```properties
JOB_PROPERTIES_FILES=JenkinsProperties.conf
```

После запуска реконфигурации или установки в логах можно будет увидеть следующее сообщение: 
```text
-----Обогащение параметров Jenkins Property Content------
В настройках Job указаны следующие паттерны наименований файлов для обогащения Jenkins Property Content: [JenkinsProperties.conf]
По указанным паттернам найдены следующие файлы: JenkinsProperties.conf
Набор переопределенных параметров можно посмотреть в режиме DEBUG
```

В Debug режиме:
```text
-----Обогащение параметров Jenkins Property Content------
В настройках Job указаны следующие паттерны наименований файлов для обогащения Jenkins Property Content: [JenkinsProperties.conf]
По указанным паттернам найдены следующие файлы: JenkinsProperties.conf
В файлах для обогащения Jenkins Property Content были указаны следующие параметры: [CONFIG_DIR_LIST:b1,b2,b3]
ключ: 'CONFIG_DIR_LIST' значение: 'b1,b2,b3'
```
