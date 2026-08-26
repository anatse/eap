# Подготовка окружения

Перед началом работы с программным компонентом CIJE необходимо обеспечить:
* Наличие у рабочего проекта области в GitLab/Bitbucket и прав доступа пользователя на создание в ней репозиториев.
* Наличие у проекта области (папки) в Jenkins;
* Права доступа пользователя на создание репозиториев в Nexus;
* Возможность сборки Docker-образов;
* Хранилище в Docker Registry, если планируется хранение Docker-образов в Docker Registry.

Для подготовки окружения компонента CIJE:

1. Убедитесь, что в GitLab/Bitbucket были созданы репозитории и [размещены артефакты дистрибутива](../../../../documents/installation-guide/preparing.md#размещение-артефактов):
   
   :::{success}
   :title: Репозиторий `ufs-pipeline`
   :collapsible:
   
   Структура репозитория `ufs-pipeline` (пример названия репозитория)
   с распакованным артефактом `CIJE-ufs-pipeline-x.y.z-bn-distrib.zip`:

   ```
   ufs-pipeline
   └───>[master]
         ├── docs/
         │    └── <...>
         ├── resources/
         │    └── <...>
         ├── src/
         │    └── <...>
         ├── vars/
         │    └── <...>
         ├── .gitignore
         ├── build.gradle
         ├── CODE_STYLE.md
         ├── CONTRIBUTING.md
         ├── gradlew
         ├── gradlew.bat
         ├── pipeline.groovy
         └── readme.md
   ```
   :::

   :::{success}
   :title: Репозиторий `jenkinsfiles`
   :collapsible:
   
   Структура репозитория `jenkinsfiles` (пример названия репозитория)
   с распакованным артефактом `CIJE-jenkinsfiles-x.y.z-bn-distrib.zip`:

   ```
   jenkinsfiles
   └───>[master]
         ├── resources/
         │    └── <...>
         ├── AddDescription.groovy
         ├── analyzeDependencies.groovy
         ├── appSec.groovy
         ├── CheckDistrib.groovy
         ├── compatTo9.groovy
         ├── dpmIntegration.groovy
         ├── generateJenkinsFile.groovy
         ├── generateReleaseNotes.groovy
         ├── generateSBOMCyclonedx.groovy
         ├── generateSBOMTrivy.groovy
         ├── generateSWIDtagAnnotations.groovy
         ├── generateSWIDtagFiles.groovy
         ├── gettingConfigXml.groovy
         ├── initializeDistribution.groovy
         ├── legacyMavenCoordinates.groovy
         ├── makeDistrForInstallEIP.groovy
         ├── makeImageReleaseNotes.groovy
         ├── moveDockerfile.groovy
         ├── propogateRNFromBinaries.groovy
         ├── securityChecks.groovy
         ├── shell.groovy
         ├── std19Sdk.groovy
         ├── std5Binaries.groovy
         ├── std5Configuration.groovy
         ├── transformDistrib.groovy
         ├── updateDistribYAML.groovy
         ├── updateVersionConf.groovy
         └── uploadQGFlags.groovy
   ```
   :::

2. Для установки настроек сборки, которые будут применяться ко всем стендам по умолчанию:
   - Создайте в проектной области GitLab/Bitbucket репозиторий **common**.
   - Создайте конфигурационный файл **common.yml** и разместите в корне репозитория **common**.
     Данный файл должен декларировать настройки по умолчанию для конфигурационных файлов пользователей
     (далее **pipeline.yml**).

     Файл **common.yml** настраивается аналогично файлу **pipeline.yml**. Подробнее о параметрах можно прочитать
     в _Руководстве разработчика CIJE_ → _Подключение и конфигурирование_ → [Конфигурирование пайплайна (pipeline.yml)](../../../../documents/developer-instructions-CIJE/configuration.md#конфигурирование-пайплайна-pipelineyml)
   
   - В Jenkins необходимо определить переменную окружения `COMMON_REPO`, указав SSH-ссылку 
     на созданный репозиторий конфигураций **common**.
   - При необходимости пользователь может переопределить координаты репозитория **common** через переменные окружения в Jenkins job:

     | Переменная окружения | Описание                                                                                               | Значение по умолчанию         |
     | -------------------- | ------------------------------------------------------------------------------------------------------ | ----------------------------- |
     | `COMMON_REPO`        | SSH-ссылка на репозиторий конфигураций **common**                                                      | -                             |
     | `COMMON_REPO_BRANCH` | Ветка репозитория конфигураций **common**                                                              | `master`                      |
     | `COMMON_FILE_PATH`   | Путь до конфигурационного файла **common.yml**, относительно корня репозитория конфигураций **common** | Корень репозитория **common** |

3. Для установки настроек сборки, которые будут применяться к конкретному стенду, создайте конфигурационный
   файл **pipeline.yml** и разместите в произвольном репозитории проекта или в специально созданном
   репозитории **pipeline** (пример названия репозитория).

   Подробнее о заполнении файла можно прочитать в _Руководстве разработчика CIJE_ → _Подключение и конфигурирование_
   → [Конфигурирование пайплайна (pipeline.yml)](../../../../documents/developer-instructions-CIJE/configuration.md#конфигурирование-пайплайна-pipelineyml)
   
:::{note}
:title: Слияние конфигурационных файлов **common.yml** и **pipeline.yml**
:collapsible:

Перед сборкой будет выполнено слияние конфигурационных файлов **common.yml** и **pipeline.yml** по следующим правилам:
1. Объекты типа `словарь` (`key: "value"`) будут рекурсивно объединены по ключам.
2. Скалярные объекты и списки будут перезаписаны. Например, список в **common.yml** перезапишется списком из **pipeline.yml**.
3. Элементы списка `extensions` должны объединяться так же как объекты типа `словарь`,
   в качестве ключа должно использоваться значение поля `name`. В случае отсутствия поля `name`
   объекты должны добавляться в конец списка `extensions`, полученного из **pipeline.yml**.

Пример **common.yml**:

<!-- start-common-yml -->

```yaml
extensions:
  - name: commonTest
    repo: common/common-test.git  # Можно указать также и полную ссылку SSH/HTTPS на репозиторий
    branch: develop
    script_path: extensions/commonTest.groovy
  - name: commonRewriteTest
    some_parameter: 'parameter from common'
    additional_common_parameter: 2
docker:
  builder: docker
```

<!-- end-common-yml -->

Пример **pipeline.yml**:

```yaml
# ...

docker:
  builder_token: "<credential>"  # ID ТУЗа с доступ на запись в Nexus
  registry_address: "<registry address>"
  nexus_url: "<path>" # Путь к области с образами

extensions:
  - customTestExtension
  - name: commonRewriteTest
    some_parameter: "SPECIFIC VALUE"
    additional_parameter: 1

# ...
```

Пример результирующего конфигурационного файла:

```yaml
# ...

docker:
  builder_token: "<credential>"  # ID ТУЗа с доступ на запись в Nexus
  registry_address: "<registry address>"
  nexus_url: "<path>" # Путь к области с образами
  builder: docker

extensions:
  - customTestExtension
  - name: commonRewriteTest
    some_parameter: "SPECIFIC VALUE"
    additional_parameter: 1
  - name: commonTest
    repo: common/common-test.git
    branch: develop
    script_path: extensions/commonTest.groovy

# ...
```

:::

4. Пользовательские конфигурации могут задаваться непосредственно через параметр Jenkins job — `USER_CONFIG`.
   Поддерживаемые варианты:
   - Если переменная `CONFIG_FILE` не задана и отсутствует файл **pipeline.yml** в рабочей директории,
     но заполнен `USER_CONFIG`, значение `USER_CONFIG` будет использовано как основной конфигурационный файл. 
   - Если в рабочей директории есть файл конфигурации (`CONFIG_FILE` или **pipeline.yml**)
     и заполнен параметр `USER_CONFIG`, производится слияние параметров в конфигурационном файле,
     приоритетными будут значения из `USER_CONFIG`.

     Слияние выполняется по следующим правилам:
     - Словари объединяются рекурсивно по ключам;
     - Скалярные объекты и списки в файле конфигурации перезаписываются значениями из `USER_CONFIG`;
     - Для списков `build`, `extensions` и аналогичных:
       - Элементы с полем `name` объединяются по этому полю, приоритетными будут значения из `USER_CONFIG`;
       - Элементы без поля `name` добавляются в конец результирующего списка.

   - Если ни один из источников конфигурации не задан, сборка завершится с ошибкой:

     ```
     "Файл конфигурации <имя_конфигурационного_файла> не найден, проверьте правильность названия файла
     в настройках Jenkins job параметр 'CONFIG_FILE' или задайте свою конфигурацию в параметре USER_CONFIG".
     ```

5. В Nexus должны быть созданы следующие репозитории:
   - `nexus-ci` (пример названия репозитория) — должен содержать зависимости для сборки.
   - `nexus-cd` (пример названия репозитория) — для выгрузки артефактов.

6. Для хранения Docker-образов создайте репозиторий в Docker Registry или в Nexus. Название репозитория может быть произвольным.

7. Проверьте наличие или создайте технические учетные записи (ТУЗ) с соответствующими правами доступа согласно таблице ниже.
   Приведенные ТУЗ будут использоваться Jenkins при выполнении пайплайна.

   | № |	Тип учетной записи |	Сервис                | Репозиторий                           | Права доступа   | Назначение                                        |
   | - | ------------------- | ---------------------- | ------------------------------------- | --------------- | ------------------------------------------------- |
   | 1 | **SSH/USER/PASS** или **USER/PASS** | BitBucket/GitLab | `ufs-pipeline`              | Чтение          | Доступ к библиотеке *BuildTools.ufs-pipeline*     |
   |   |                     | BitBucket/GitLab       | `jenkinsfiles`                        | Чтение          | Доступ к библиотеке *BuildTools.jenkinsfiles*     |
   |   |                     | BitBucket/GitLab       | `common`                              | Чтение + Запись | Доступ к конфигурационному файлу **common.yml**   |
   |   |                     | BitBucket/GitLab       | Репозиторий c файлом **pipeline.yml** | Чтение + Запись | Доступ к конфигурационному файлу **pipeline.yml** |
   | 2 | **USER/PASS**       | Nexus                  | `nexus-ci`	                          | Чтение	        | Доступ к артефактам CI                            |
   | 3 | **USER/PASS**       | Nexus                  | `nexus-cd`                            | Запись          | Публикация артефактов CD                          |
   | 4 | **USER/PASS**       | Docker Registry/Nexus  | Репозиторий с Docker-образами         | Чтение + Запись | Отправка образов в Docker Registry                |
   | 5 | **USER/PASS**       | Confluence             | -                                     | Чтение          | Загрузка вложений со страниц Confluence (если документация к инсталляционному пакету находится в Confluence) |

   :::{attention}
   Библиотека NexusLib не поддерживает использование спецсимволов `$` и `'` в паролях.
   Рекомендуется избегать этих символов при формировании пароля.
   :::

   Для ТУЗ типа **SSH/USER/PASS** сгенерируйте **приватный** и **публичный** SSH-ключи.

   **Публичную часть** ключа добавьте в учетную запись GitLab/Bitbucket согласно инструкции
   соответствующего сервиса:
   + для GitLab читайте инструкцию [Add an SSH key to your GitLab account](https://docs.gitlab.com/user/ssh/#add-an-ssh-key-to-your-gitlab-account)
   + для Bitbucket читайте инструкцию [Provide Bitbucket Cloud with your public key](https://support.atlassian.com/bitbucket-cloud/docs/set-up-repository-access-keys-on-macos/#Provide-Bitbucket-Cloud-with-your-public-key)

8. В проектной области Jenkins добавьте данные учетных записей (credentials) в соответствии 
   с документацией Jenkins — [Using credentials](https://www.jenkins.io/doc/book/using/using-credentials/).
   Заполните следующие поля:

     | Поле           | Значение для **SSH/USER/PASS**                                       | Значение для **USER/PASS** |
     | -------------- | -------------------------------------------------------------------- | ----------------------------------- |
     | **Kind**       | **SSH Username with private key**                                    | **Username with password**          |
     | **ID**         | `git_ssh_tech`                                                       | `user_pass_tech`                    |
     | **Username**   | `git_ssh_tech`                                                       | Логин от учетной записи             |
     | **Password**   | -                                                                    | Пароль от учетной записи            |
     | **Private key** <br> (для активации поля установите флажок **Enter directly**) | **Приватная часть** SSH-ключа, сгенерированного в предыдущем шаге | - |
     | **Passphrase** | Фраза-пароль, введенная при генерации SSH-ключа, если использовалась | -                                    |

9. Настройте сборку Docker-файлов c инструментом BuildKit, для этого:
   - Создайте сущность сборщика командой: 

     ```bash
     docker buildx create --use --name=builder --driver-opt image=$BUILDER_IMAGE
     ```

     где:
     - `builder` — название сборщика (может быть произвольным);
     - `$BUILDER_IMAGE` — путь до базового образа BuildKit (например, образ `buildkit:buildx-stable-1`).

   - Установите созданный сборщик активным по умолчанию, экспортировав переменную окружения `BUILDX_BUILDER` командой:

     ```bash
     export BUILDX_BUILDER=builder
     ```
   
     где `builder` — название сборщика, созданного в предыдущем шаге.

   - Укажите конфигурационный файл Docker с настройками Buildx (**.docker**), экспортировав переменную окружения `DOCKER_CONFIG`:

     ```bash
     export DOCKER_CONFIG=/full/path/to/.docker
     ```

     где `/full/path/to/.docker` — полный путь к конфигурационному файлу Docker.
