# Подключение и конфигурирование

## Создание Jenkins job сборки Solution

`Solution packer job:`

1. Создать пайплайн (New Item → `Pipeline`).
2. Перейти в конфигурацию Jenkins job и подключить библиотеку:
    * В разделе `Pipeline` в поле **Definition** выбрать из выпадающего списка `Pipeline script from SCM`.
    * Для **SCM** выбрать `Git`.
    * В качестве **Repository URL** указать `ssh://git@solution-packer.git`.
    * **Credentials** – ID credentials в Jenkins c типом `SSH Username with private key`.
    * В поле **Script path** ввести `packer.groovy`.

При первом запуске Jenkins job появятся параметры с описанием. Часть параметров имеют значения по-умолчанию (при необходимости можно переопределить), некоторые необходимо будет заполнить самостоятельно.

### Параметры Jenkins Job для заполнения

| Параметр                          | Описание                                                                                                                                                                                                                                                                                                                                                                                                                      |
| --------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `COMPONENTS`                      | `GroupId:ArtifactId:Type:Classifier:Version` используемого дистрибутива <br> Для его заполнения необходимо выбрать в **Nexus** необходимый дистрибутив и справа, в разделе **Usage**, выбрать `Apache Buildr` <br> Далее для каждого компонента копировать полученное значение в столбик. Пример: <br> `'Nexus_PROD:CI02676597_TSK:zip:distrib:D-4.5.0-82-bin'` <br> `'Nexus_PROD:CI02676597_TSK:zip:distrib:D-4.5.0-82-cfg'` |
| `NEXUS_CRED`                      | ID credentials в Jenkins c типом `username with password`                                                                                                                                                                                                                                                                                                                                                                     |
| `ARTIFACT_ID`                     | Solution ARTIFACT_ID                                                                                                                                                                                                                                                                                                                                                                                                          |
| `VERSION`                         | Версия Solution <br> При желании можно добавить номер сборки в версию с помощью переменной `${BUILD_NUMBER}` <br> Пример: `1.3.0-${BUILD_NUMBER}`                                                                                                                                                                                                                                                                             |
| `JAVA_TOOL`                       | Версия JDK, необязательный параметр <br> Если для используемого агента требуется указать `JAVA_HOME` — можно создать в job как строковый параметр                                                                                                                                                                                                                                                                             |
| `EXCLUDE`                         | Файлы, исключаемые из распаковки                                                                                                                                                                                                                                                                                                                                                                                              |
| `GROOVY_VERSION`                  | Используемая версия Groovy                                                                                                                                                                                                                                                                                                                                                                                                    |
| `MAVEN_VERSION`                   | Используемая версия Maven                                                                                                                                                                                                                                                                                                                                                                                                     |
| `SOLUTION_COMPONENTS_DIR`         | Имя директории, в которую будут скачиваться компоненты на агенте                                                                                                                                                                                                                                                                                                                                                              |
| `DEPENDENCY_RESOLVER_CONFIGS_DIR` | Имя директории, в которую будет скачен файл конфигурации для Dependency Resolver                                                                                                                                                                                                                                                                                                                                              |
| `DEPENDENCY_RESOLVER_DIR`         | Имя директории, в которую будет скачена библиотека Dependency Reslover                                                                                                                                                                                                                                                                                                                                                        |

## Создание Jenkins job сборки пакета Solution

`Solution publisher job:`

1. Создать пайплайн (New Item → `Pipeline`).
2. Перейти в конфигурацию Jenkins job и подключить библиотеку:
* В разделе `Pipeline` в поле **Definition** выбрать из выпадающего списка `Pipeline script from SCM`.
* Для **SCM** выбрать `Git`.
* В качестве **Repository URL** указать `ssh://git@solution-packer.git`.
* **Credentials** – ID credentials в Jenkins c типом `SSH Username with private key`.
* В поле **Script path** ввести `publisher.groovy`.

При первом запуске Jenkins job появятся параметры с описанием. Часть параметров имеют значения по-умолчанию (при необходимости можно переопределить), некоторые необходимо будет заполнить самостоятельно.

### Параметры Jenkins Job для заполнения

| Параметр        | Описание                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `COMPONENTS`    | `'GroupId:ArtifactId:Type:Classifier:Version'` дистрибутива <br> Для его заполнения необходимо выбрать в Nexus необходимый дистрибутив и справа, в разделе **Usage**, выбрать `Apache Buildr` <br> Далее для каждого компонента копировать полученное значение в столбик. Пример: <br> `'Nexus_PROD:CI02676597_TSK:zip:distrib:D-4.5.0-82-owned'` <br> `'Nexus_PROD:CI02676597_TSK:zip:distrib:D-4.5.0-82-party'` <br> `'Nexus_PROD:CI02676597_TSK:zip:distrib:D-4.5.0-82-vendor'` <br><br> **Внимание!** <br> Суффиксы `owned`, `party`, `vendor` находятся в версии разделенного дистрибутива |
| `NEXUS_CRED`    | ID credentials в Jenkins c типом `username with password`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `SBERSIGN_CRED` | ID credentials в Jenkins c типом `username with password`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `ARTIFACT_ID`   | Solution ARTIFACT_ID                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `VERSION`       | Версия Solution. При желании можно добавить номер сборки в версию с помощью переменной `${BUILD_NUMBER}` <br> Пример: `1.3.0-${BUILD_NUMBER}`                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `SOLUTION_DIR`  | Имя директории, в которой будет собираться пакет Solution                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `MAVEN_VERSION` | Используемая версия Maven                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |

### Параметры Jenkins Job для заполнения

| Параметр        | Описание                                                                                                                                          |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| `NEXUS_CRED`    | ID credentials в Jenkins c типом `username with password`                                                                                         |
| `ARTIFACT_ID`   | Solution ARTIFACT_ID                                                                                                                              |
| `VERSION`       | Версия Solution <br> При желании можно добавить номер сборки в версию с помощью переменной `${BUILD_NUMBER}` <br> Пример: `1.3.0-${BUILD_NUMBER}` |
| `SOLUTION_ID`   | Зарегистрированный КЭ Solution <br> Для Solution, зарегистрированных на стороне заказчика. Необходим при передаче Solution заказчику              |
| `JAVA_TOOL`     | Версия JDK, необязательный параметр <br> Если для используемого агента требуется указать `JAVA_HOME` — можно создать в job как строковый параметр |
| `MAVEN_VERSION` | Используемая версия Maven                                                                                                                         |

## Создание Jenkins job пересборки Docker образов, обновления конфигураций и SDK для компонентов Solution

`Solution merger job:`

1. Создать пайплайн (New Item → Pipeline).
2. Перейти в конфигурацию Jenkins job и подключить библиотеку:
    * В разделе `Pipeline` в поле **Definition** выбрать из выпадающего списка `Pipeline script from SCM`.
    * Для **SCM** выбрать `Git`.
    * В качестве **Repository URL** указать `ssh://git@solution-merger.git`.
    * **Credentials** – ID credentials в Jenkins c типом `SSH Username with private key`.
    * В поле **Script path** ввести `merge.groovy`.

При первом запуске Jenkins job появятся параметры с описанием. Часть параметров имеют значения по умолчанию (при необходимости можно переопределить), некоторые необходимо будет заполнить самостоятельно.

### Параметры Jenkins Job для заполнения

| Параметр        | Описание                                                                                                                                                    |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `JENKINS_NODE`  | Метка агента Jenkins, на котором будет выполняться job                                                                                                      |
| `CONFIG_REPO`   | Адрес репозитория (SSH ссылка), в котором находится файл конфигурации                                                                                       |
| `CONFIG_BRANCH` | Ветка репозитория с файлом конфигурации, по умолчанию используется ветка `master`                                                                           |
| `GROUP_ID`      | GroupId Solution, `merge` которого необходимо осуществить                                                                                                   |
| `ARTIFACT_ID`   | ArtifactId Solution, `merge` которого необходимо осуществить                                                                                                |
| `VERSION`       | Версия Solution для merge <br> При желании можно добавить номер сборки в версию с помощью переменной `${BUILD_NUMBER}` <br> Пример: `1.3.0-${BUILD_NUMBER}` |
| `EXCLUDE`       | Файлы, исключаемые из распаковки                                                                                                                            |
| `dpmPhaseID`    | Параметр, позволяющий запускать Jenkins job из конвейеров DPM                                                                                               |
| `SOLUTION_DIR`  | Имя директории, в которую будет скачиваться пакет Solution                                                                                                  |

### Создание конфигурационного файла

В репозитории с конфигурацией должен лежать файл `merger.yml`, заполненный следующим образом:

```yaml
build_history:
  builds:
    days: 100                 # сколько дней хранить сборки
    num: 30                   # количество сборок для хранения

tooling:                      # какие конкретно утилиты использовать из инструментария Jenkins
  jdk: openjdk-11.0.11_linux  # версия JDK, которую будет использовать Maven для скачивания и загрузки компонентов
  maven: Maven 3.6.3          # версия Maven, используемая для скачивания и загрузки архивов
  npm: v7.5.0-linux-x64       # версия NPM
  groovy: Groovy-3.0.7        # версия Groovy, которой будет объединяться дистрибутив (из owned и party), версия Groovy должна быть 3.x и выше

repositories:
  solution:
    download: # адрес репозитория и ID credentials в Jenkins для скачивания Solution
      url: https://<...>/nexus/content/repositories/Nexus_PROD_OUT/
      creds: demoCD
    upload:   # адрес репозитория и ID credentials в Jenkins для загрузки объединенного Solution
      url: https://<...>/nexus/content/repositories/Nexus_PROD_OUT/
      creds: demoCD
  maven:      
    download: # адрес репозитория и ID credentials в Jenkins для загрузки Maven плагинов
      url: http://<...>/nexus/content/repositories/central
      creds: demoCD
    upload:   # адрес репозитория и ID credentials в Jenkins для загрузки Maven артефактов (SDK)
      url: http://<...>/nexus/content/repositories/efs_release
      creds: demoCD
  npm:        # адрес репозитория и ID credentials в Jenkins для загрузки NPM артефактов (SDK)
    url: https://<...>/nexus/content/repositories/some-npm-repo
    creds: demoCD
docker:
  registry:   # адрес репозитория и ID credentials в Jenkins для сборки и загрузки Docker образов
    url: https://registry.<...>.ru
    creds: 4627c8e5-ab42-4e76-a816-ce2ec6e718fc
  # путь для загрузки Docker образов
  registry_path: efs-dev/ci01976100/ci02210881_as_efs_devops_pipeline_dev
  # маппинг базовых образов
  base_image_mapping:
    - from: .*some/regex.*
      to: registry.<...>.ru/some_path/base_url
    - from: .*openjdk11.*
      to: registry.<...>.ru/efs/base/rhel7openjdk11:7.6-252.1561619826-86
  # маппинг ссылок на образы (применяется, чтобы заменить ссылки на Sidecar)
  image_link_mapping:
    "mona/agent@sha256:[0-9a-f]{64}" : "mona/agent@sha256:<...>"
    "supa/client@sha256:[0-9a-f]{64}" : "supa/client@sha256:<...>"
```
>️ Указывая ссылки на образы, можно воспользоваться функциональностью подмены путей к образам по регулярному выражению и указать в качестве значения требуемые переменные.
Или, если это **Sidecar**, который находится в другом КЭ и `{{ registry_path }}` продукта к нему не подходит, можно вместо `{{ registry_path }}` указать сразу правильный путь.
Например:

```yaml
image_link_mapping:
"\\$\\{some.custom.registry.path.parameter\\}/<host>/xxx_xxxx/xxxx/some-component-app": "{{ registry }}/{{ registry_path }}/cixxxxxxxx/xxxxxxxx/some-component-app"
"/<host>/yyy_yyyy/yyyy/some-sidecar": "/ciyyyyyyy/yyyyyyy/some-sidecar"
```

:::{attention}
Solution merger не поддерживает регулярные выражения, содержащие специальные символы "\s", соответствующие одиночному символу пустого пространства, включая пробел, табуляцию, прогон страницы, перевод строки.
:::

## Создание Jenkins job распаковки Solution

`Solution unpacker job:`

1. Создать пайплайн (New Item → Pipeline).
2. Перейти в конфигурацию Jenkins job и подключить библиотеку:
    * В разделе `Pipeline` в поле **Definition** выбрать из выпадающего списка `Pipeline script from SCM`.
    * Для **SCM** выбрать `Git`.
    * В качестве **Repository URL** указать `ssh://git@solution-unpacker.git`.
    * **Credentials** – ID credentials в Jenkins c типом `SSH Username with private key`.
    * В поле **Script path** ввести `unpackSolution.groovy`.

При первом запуске Jenkins job появятся параметры с описанием. Часть параметров имеют значения
по умолчанию (при необходимости можно переопределить), некоторые необходимо будет заполнить
самостоятельно.

### Параметры Jenkins Job для заполнения

| Параметр        | Описание                                                                                                                                                      |
| --------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `JENKINS_NODE`  | Метка агента Jenkins, на котором будет выполняться job                                                                                                        |
| `CONFIG_REPO`   | Адрес репозитория (SSH ссылка), в котором находится файл конфигурации                                                                                         |
| `CONFIG_BRANCH` | Ветка репозитория с файлом конфигурации, по умолчанию используется ветка `master`                                                                             |
| `GROUP_ID`      | GroupId Solution                                                                                                                                              |
| `ARTIFACT_ID`   | ArtifactId Solution                                                                                                                                           |
| `VERSION`       | Версия Solution для `merge` <br> При желании можно добавить номер сборки в версию с помощью переменной `${BUILD_NUMBER}` <br> Пример: `1.3.0-${BUILD_NUMBER}` |
| `SOLUTION_DIR`  | Имя директории, в которую будет скачиваться пакет Solution                                                                                                    |

### Создание конфигурационных файлов

В репозитории с конфигурацией нужно разместить следующие файлы:
* `environment.yml` — конфигурационный файл, описывающий используемые репозитории и настройки окружения.
* `artifactRenameRules.csv` — таблица соответствия координат groupId/artifactId артефактов Solution координатам groupId/artifactId в репозиториях целевого хранилища.

> `artifactRenameRules.csv` необязателен для размещения. Он создается и заполняется в процессе работы самой Jenkins job.

Пример заполнения файла **_environment.yml_**:

```yaml
build_history:
days: 100             # сколько дней хранить сборки
num: 3                # сколько сборок хранить
repositories:
  central:            # адрес репозитория-зеркала central, УЗ по умолчанию - ci
    src: http://<...>/nexus/content/repositories/central
    creds: demoCD     # для репозиториев можно указывать УЗ по отдельности
  solution:           # адрес репозитория, где лежат Solution
    src: https://<...>/nexus/content/repositories/Nexus_PROD_OUT/
  cd:                 # адрес репозитория, куда раскладывать дистрибутивы
    src: https://<...>/nexus/content/repositories/Nexus_PROD
gitRepositories:      # перечень репозиториев, для загрузки дистрибутивов, состоящих из git-репозиториев
  repoId1:            # реквизиты для загрузки каждого из репозиториев, взятых из свойства <repoId> pom.xml
    src: ssh://git-server/project/repo.git
    creds: demoCD_ssh
credentials:
  ci: demoCD          # УЗ для доступа к Maven-репозиторию, для скачивания плагинов Maven (для взаимодействия с репозиториями)
  cd: demoCD          # УЗ для загрузки дистрибутивов в Nexus
  solution: demoCD    # УЗ для загрузки Solution
  ssh: demoCD_ssh     # УЗ типа SSH, под которой будут пушиться дистрибутивы с репозиторияими
java:                 # настройка инструментария
  jdk: openjdk-11.0.11_linux
  maven: Maven 3.6.3
extensions:           # Блок для подключения точек расширения (подробнее см. "Инструменты трансформации дистрибутива в процессе распаковки")
```

:::{attention}
При первичной распаковке Solution репозитории, созданные в GitLab/Bitbucket для распаковки дистрибутива Solution, должны быть пустыми. При обновлении Solution (когда в распаковываемых репозиториях уже есть предыдущая версия Solution) очищать репозитории нет необходимости.
:::
