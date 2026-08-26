# Подготовка окружения

Пользователю, производящему подготовку окружения, необходимо обеспечить:
- Наличие у рабочего проекта области в GitLab/Bitbucket. Название проектной области может быть
  произвольное (например, `exampleProjectName`).
- Наличие у пользователя прав доступа на создание репозиториев в проектной области GitLab/Bitbucket,
  а также на получение и выдачу другим участникам права на чтение и запись в созданных репозиториях
  (включая право на внесение изменений в ветви **main**/**master**).
- Возможность аутентификации локальной машины, на которой происходит установка, к проектной области
  Bitbucket/GitLab по SSH. Для этого на локальной машине сгенерируйте **приватный** и **публичный** SSH-ключи.
  **Публичную часть** ключа добавьте в учетную запись GitLab/Bitbucket согласно инструкции
  соответствующего сервиса:
   + для GitLab читайте инструкцию [Add an SSH key to your GitLab account](https://docs.gitlab.com/user/ssh/#add-an-ssh-key-to-your-gitlab-account)
   + для Bitbucket читайте инструкцию [Provide Bitbucket Cloud with your public key](https://support.atlassian.com/bitbucket-cloud/docs/set-up-repository-access-keys-on-macos/#Provide-Bitbucket-Cloud-with-your-public-key)
- Права доступа пользователя на создание репозиториев в Nexus, а также на получение и выдачу другим
  участникам права на чтение и запись в созданных репозиториях.
- Наличие у проекта области (папки) в Jenkins.

Для подготовки окружения к процессу установки продукта Platform V DevOps Tools (DOT) выполните следующие шаги:

1. Установите необходимое программное обеспечение, приведенное в [системных требованиях](system-requirements.md).
2. [Подготовьте элементы развертывания](#подготовка-элементов-развертывания).
3. [Разместите артефакты дистрибутива в репозиториях GitLab/Bitbucket и Nexus](#размещение-артефактов).
3. [Настройте окружение компонента Deploy tools (CDJE)](#подготовка-окружения-компонента-deploy-tools-cdje)
4. [Настройте окружение компонента Delivery Tools (DTDS)](#подготовка-окружения-компонента-delivery-tools-dtds)
5. [Настройте окружение компонента Build tools (CIJE)](#подготовка-окружения-компонента-build-tools-cije)
6. [Настройте окружение компонента AutoInstaller (AENG)](#подготовка-окружения-компонента-autoinstaller-aeng)

Подготовка окружения осуществляется индивидуально для каждого из входящих в состав продукта программных компонентов (в зависимости от поставки):

| №   | Компонент                       | Элементы                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
|-----|---------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 1.  | Компонент Build tools (CIJE)    | ◦ *BuildTools.jenkinsfiles* – репозиторий с точками расширения. <br> ◦ *BuildTools.ufs-pipeline* – пайплайн для сборки продуктов и решений Platform V / Бизнес-приложений.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| 2.  | Компонент Deploy tools (CDJE)   | ◦ *DeployTools.pipeline* – пайплайн для развертывания продуктов Platform V / Бизнес - приложений. <br> ◦ *DeployTools.scripts* – скрипты Ansible для развертывания продуктов Platform V / Бизнес - приложений. <br> ◦ *DeployTools.service* – пайплайн для Jenkins Service job продуктов Platform V / Бизнес-приложений. <br> ◦ *DeployTools.service.release* – версионирование пайплайн для Service job компонента CDJE. <br> ◦ *DeployTools.service.configuration* – конфигурация для Service job компонента CDJE. <br> ◦ *orch_job* – пайплайн Orchestration job. <br> ◦ *Installer.Migration* – утилиты миграции файлов конфигураций. <br> ◦ *Installer.Common* – набор общих для определенной среды параметров и значений по умолчанию. <br> ◦ *DeployTools.default_common* - исходный common-дистрибутив по умолчанию. <br> ◦ *version.conf* - файл с версиями установленных компонентов |
| 3.  | Компонент AutoInstaller (AENG)  | ◦ *Autoinstaller.bin* – инструмент сценарного развертывания. <br> ◦ *Autoinstaller.pipeline* – пайплайн для запуска сценарного развертывания.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| 4.  | Компонент Delivery Tools (DTDS) | ◦ *DeliveryTools.solution-packer* – пайплайн по сборке Solution в ZIP-пакет. <br> ◦ *DeliveryTools.solution-unpacker* – пайплайн по подготовке Solution к развертыванию. <br> ◦ *DeliveryTools.solution-merge* – пайплайн дополнения продукта зависимостями. <br> ◦ *DeliveryTools.dependency-resolver* – библиотека для выделения GPL лицензий из дистрибутива. <br> ◦ *DeliveryTools.lib-nexus* – библиотека для взаимодействия с Nexus. <br> ◦ *DeliveryTools.lib-docker* – библиотека скриптов сборки Docker-образов. <br> ◦ *DeliveryTools.lib-extension* - библиотека, расширяющая базовую функциональность процесса передачи продуктов Platform V / Бизнес-приложений. <br> ◦ *DeliveryTools.lib-exception* - библиотека для стандартизации всех ошибок в инструментах Delivery Tools. <br> ◦ *DeliveryTools.delivery-lite* - консольная версия библиотек Delivery Tools                |

## Подготовка элементов развертывания

1. Загрузите на локальную машину дистрибутив поставки продукта Platform V DevOps Tools (DOT) — `DOT-x.y.z-bn-distrib.zip`.

2. Распакуйте дистрибутив. В состав поставки продукта Platfrom V DevOps Tools (DOT) входят три архива:
   - `DOT-x.y.z-bn-`**`owned`**`-distrib.zip` — дистрибутив продукта производства SberTech (АО «СберТех»);
   - `DOT-x.y.z-bn-`**`party`**`-distrib.zip` — внешние opensource JAR-библиотеки;
   - `DOT-`**`doc`**`-x.y.z-bn-distrib.zip` — дистрибутив с документацией продукта.

3. Создайте репозитории в проектных областях GitLab/Bitbucket и Nexus согласно таблице ниже. Названия репозиториев могут быть произвольными.

   В данных репозиториях в дальнейшем будут размещаться артефакты дистрибутива. При первичной установке репозитории должны быть пустыми.
   При обновлении продукта (когда в репозиториях уже присутствует предыдущая версия артефактов) очищать данные репозитории не требуется.

   :::{warning}
   Все репозитории (GitLab/Bitbucket) должны быть созданы в одной инсталляции GitLab/Bitbucket и в одной проектной области.
   :::

   (1)=

   | №   | Название артефакта`*`                                                                                 | Репозиторий для размещения | Пример названия репозитория                                       |
   |-----|-------------------------------------------------------------------------------------------------------|----------------------------|-------------------------------------------------------------------|
   | 1.  | *`BuildTools.ufs-pipeline`* <br> *`CIJE-ufs-pipeline-x.y.z-bn-distrib.zip`*                           | GitLab/Bitbucket           | `ufs-pipeline`                                                    |
   | 2.  | *`BuildTools.jenkinsfiles`* <br> *`CIJE-jenkinsfiles-x.y.z-bn-distrib.zip`*                           | GitLab/Bitbucket           | `jenkinsfiles`                                                    |
   | 3.  | *`DeployTools.scripts`* <br> *`CDJE-scripts-x.y.z-bn-distrib.zip`*                                    | GitLab/Bitbucket           | `scripts`                                                         |
   | 4.  | *`DeployTools.pipeline`* <br> *`CDJE-pipeline-x.y.z-bn-distrib.zip`*                                  | GitLab/Bitbucket           | `pipeline`                                                        |
   |     | *`DeployTools.service`* <br> *`CDJE-service-x.y.z-bn-distrib.zip`*                                    | GitLab/Bitbucket           | `pipeline/service` <br> _(ветка в `pipeline`)_ `**`               |
   |     | *`DeployTools.service_release`* <br> *`CDJE-release-service-x.y.z-bn-distrib.zip`*                    | GitLab/Bitbucket           | `pipeline/release_service` <br> _(ветка в `pipeline`)_ `**`       |
   |     | *`DeployTools.service_configuration`* <br> *`CDJE-service-configuration-x.y.z-bn-distrib.zip`*        | GitLab/Bitbucket           | `pipeline/service_configuration` <br> _(ветка в `pipeline`)_ `**` |
   |     | *`DeployTools.orch_job`* <br> *`CDJE-orch-x.y.z-bn-distrib.zip`*                                      | GitLab/Bitbucket           | `release_orch`  <br> _(ветка в `pipeline`)_ `**`                  |
   |     | *`DeployTools.default_common`* <br> *`CDJE-default-common-x.y.z-bn-distrib.zip`*                      | GitLab/Bitbucket           | `default_common`  <br> _(ветка в `pipeline`)_ `**`                |
   | 5.  | *`Installer.Migration`* <br> *`CI01027846_AS_EFS_Installer.Migration-D-xy.abc.de-number-distrib.zip`* | Nexus                      | `Installer-Migration`                                             |
   | 6.  | *`Installer.Common`* <br> *`CI01027901_AS_EFS_Installer.Common-D-xy.abc.de-number-distrib.zip`*       | Nexus                      | `Installer-Common`                                                |
   | 7.  | *`Autoinstaller.bin`* <br> *`AUTOINSTALLER-D-xy.abc.de-fgj-distrib.zip`*                              | Nexus                      | `Autoinstaller`                                                   |
   | 8.  | *`Autoinstaller.pipeline`* <br> *`AENG-autoinstaller-x.y.z-bn-distrib.zip`*                           | GitLab/Bitbucket           | `Autoinstaller-pipeline`                                          |
   | 9.  | *`DeliveryTools.solution-packer`* <br> &nbsp;*`DTDS-solution-packer-x.y.z-bn-distrib.zip`* **\***     | GitLab/Bitbucket           | `solution-packer`                                                 |
   | 10. | *`DeliveryTools.solution-unpacker`* <br> &nbsp;*`DTDS-solution-unpacker-x.y.z-bn-distrib.zip`*        | GitLab/Bitbucket           | `solution-unpacker`                                               |
   | 11. | *`DeliveryTools.solution-merge`* <br> &nbsp;*`DTDS-solution-merger-x.y.z-bn-distrib.zip`*             | GitLab/Bitbucket           | `solution-merger`                                                 |
   | 12. | *`DeliveryTools.dependency-resolver`* <br> &nbsp;*`DTDS-dependency-resolver-x.y.z-bn-distrib.zip`*    | GitLab/Bitbucket           | `dependency-resolver`                                             |
   | 13. | *`DeliveryTools.lib-nexus`* <br> &nbsp;*`DTDS-lib-nexus-x.y.z-bn-distrib.zip`*						 | GitLab/Bitbucket           | `lib-nexus`                                                       |
   | 14. | *`DeliveryTools.lib-docker`* <br> &nbsp;*`DTDS-lib-docker-x.y.z-bn-distrib.zip`*                      | GitLab/Bitbucket           | `lib-docker`                                                      |
   | 15. | *`DeliveryTools.lib-extension`* <br> &nbsp;*`DTDS-lib-extension-x.y.z-bn.zip`*                        | GitLab/Bitbucket           | `lib-extension`                                                   |
   | 16. | *`DeliveryTools.lib-exception`* <br> &nbsp;*`DTDS-lib-exception-x.y.z-bn.zip`*                        | GitLab/Bitbucket           | `lib-exception`                                                   |
   | 17. | *`DeliveryTools.delivery-lite`* <br> &nbsp;*`DTDS-delivery-lite-x.y.z-bn.zip`*                        | GitLab/Bitbucket           | `delivery-lite`                                                   |
   | 18. | *`version.conf`* <br> *`CDJE-scripts-version-x.y.z-bn-distrib.zip`*                                   | GitLab/Bitbucket           | `versionDeployTools.scripts`                                      |
   | 19. | *`DOT-doc-x.y.z-bn-distrib.zip`*                                                                      | Nexus                      | `documentation`                                                   |

   **`*`** Актуальные версии указаны в файле version.conf (DOT-x.y.z-n-distrib\DOT-x.y.z-n-owned-distrib\scripts-version-CDJE-x.y.z-n-distrib)
   в ветке (branch) `release/artifact-versions-x.y.z`.
   **`**`** Указанные ветки будут автоматически созданы в репозитории `pipeline` в дальнейшем при размещении артефактов.
   Дополнительно создавать их не требуется.

## Размещение артефактов

:::{attention}
Если у вас предустановлена более ранняя версия компонента Delivery Tools (DTDS), перейдите к п. 3 данного раздела.
:::

1. Распакуйте архив продукта `DOT-x.y.z-bn-`**`owned`**`-distrib.zip` и содержащиеся в нем архивы. 

2. Содержимое следующих архивов перенесите в созданные репозитории в GitLab/Bitbucket со всеми лежащими в них ветками и коммитами:

   | №   | Название артефакта`*`                                                                              | Пример названия репозитория |
   |-----|----------------------------------------------------------------------------------------------------|-----------------------------|
   | 1.  | *`DeliveryTools.solution-unpacker`* <br> &nbsp;*`DTDS-solution-unpacker-x.y.z-bn-distrib.zip`*     | `solution-unpacker`         |
   | 2.  | *`DeliveryTools.solution-merge`* <br> &nbsp;*`DTDS-solution-merger-x.y.z-bn-distrib.zip`*          | `solution-merger`           |
   | 3.  | *`DeliveryTools.dependency-resolver`* <br> &nbsp;*`DTDS-dependency-resolver-x.y.z-bn-distrib.zip`* | `dependency-resolver`       |
   | 4.  | *`DeliveryTools.lib-nexus`* <br> &nbsp;*`DTDS-lib-nexus-x.y.z-bn-distrib.zip`*				      | `lib-nexus`                 |
   | 5.  | *`DeliveryTools.lib-docker`* <br> &nbsp;*`DTDS-lib-docker-x.y.z-bn-distrib.zip`*                   | `lib-docker`                |
   | 6.  | *`DeliveryTools.lib-extension`* <br> &nbsp;*`DTDS-lib-extension-x.y.z-bn.zip`*                     | `lib-extension`             |
   | 7.  | *`DeliveryTools.lib-exception`* <br> &nbsp;*`DTDS-lib-exception-x.y.z-bn.zip`*                     | `lib-exception`             |
   | 8.  | *`DeliveryTools.delivery-lite`* <br> &nbsp;*`DTDS-delivery-lite-x.y.z-bn.zip`*                     | `delivery-lite`             |

   Для переноса содержимого архивов:
   
   - Перейдите в папку `.git` соответствующего архива. Например, `DTDS-lib-extension-x.y.z-bn/.git`.
   - Откройте терминал в данной папке.
   - Последовательно выполните команды:

     ```
     git remote add solution-target ssh://<git_repo>
     git push --all solution-target
     git push --tags solution-target
     ```

     где:
     - `solution-target` — название удаленного репозитория, куда переносится архив;
     - `ssh://<git_repo>` — SSH-путь к репозиторию.

   В результате переноса будут сформированы репозитории со следующей структурой:

   :::{success}
   :title: Репозиторий `solution-unpacker`
   :collapsible:
   
   Структура репозитория `solution-unpacker` (пример названия репозитория)
   с распакованным артефактом `DTDS-solution-unpacker-x.y.z-bn-distrib.zip`:

   ```
   solution-unpacker
   └───>[release/<версия DevOpsTools (DOT)]
         ├── resources/unpacker/
         │    └── configExample.yml
         ├── vars/
         │    └── <...>
         ├── README.md
         ├── ReleaseNotes.json
         └── unpackSolution.groovy
   ```
   :::

   :::{success}
   :title: Репозиторий `solution-merger`
   :collapsible:
   
   Структура репозитория `solution-merger` (пример названия репозитория)
   с распакованным артефактом `DTDS-solution-merger-x.y.z-bn-distrib.zip`:

   ```
   solution-merger
   └───>[release/<версия DevOpsTools (DOT)]
         ├── vars/
         │    └── <...>
         ├── merge.groovy
         └── README.md
   ```
   :::

   :::{success}
   :title: Репозиторий `dependency-resolver`
   :collapsible:
   
   Структура репозитория `dependency-resolver` (пример названия репозитория)
   с распакованным артефактом `DTDS-dependency-resolver-x.y.z-bn-distrib.zip`:

   ```
   dependency-resolver
   └───>[release/<версия DevOpsTools (DOT)]
         ├── pipeline/
         │    └── <...>
         ├── src/
         │    └── <...>
         ├── .gitignore
         ├── keystore.jks
         ├── merge.groovy
         ├── pom.xml
         ├── README.md
         └── split.groovy
   ```
   :::

   :::{success}
   :title: Репозиторий `lib-nexus`
   :collapsible:
   
   Структура репозитория `lib-nexus` (пример названия репозитория)
   с распакованным артефактом `DTDS-lib-nexus-x.y.z-bn-distrib.zip`:

   ```
   lib-nexus
   └───>[release/<версия DevOpsTools (DOT)]
         ├── resources/
         │    └── pom.xml
         ├── vars/
         │    └── <...>
         └── README.md
   ```
   :::

   :::{success}
   :title: Репозиторий `lib-docker`
   :collapsible:
   
   Структура репозитория `lib-docker` (пример названия репозитория)
   с распакованным артефактом `DTDS-lib-docker-x.y.z-bn-distrib.zip`:

   ```
   lib-docker
   └───>[release/<версия DevOpsTools (DOT)]
         ├── vars/
         │    └── <...>
         ├── README.md
         └── ReleaseNotes.json
   ```
   :::

   :::{success}
   :title: Репозиторий `lib-extension`
   :collapsible:
   
   Структура репозитория `lib-extension` (пример названия репозитория)
   с распакованным артефактом `DTDS-lib-extension-x.y.z-bn.zip`:

   ```
   lib-extension
   └───>[release/<версия DevOpsTools (DOT)]
         ├── vars/
         │    └── <...>
         └── README.md
   ```
   :::

   :::{success}
   :title: Репозиторий `lib-exception`
   :collapsible:
   
   Структура репозитория `lib-exception` (пример названия репозитория)
   с распакованным артефактом `DTDS-lib-exception-x.y.z-bn.zip`:

   ```
   lib-exception
   └───>[release/<версия DevOpsTools (DOT)]
         ├── src/
         │    └── <...>
         ├── vars/
         │    └── <...>
         ├── README.md
         └── ReleaseNotes.json
   ```
   :::

   :::{success}
   :title: Репозиторий `delivery-lite`
   :collapsible:
   
   Структура репозитория `delivery-lite` (пример названия репозитория)
   с распакованным артефактом `DTDS-delivery-lite-x.y.z-bn.zip`:

   ```
   delivery-lite
   └───>[release/<версия DevOpsTools (DOT)]
         ├── lib/
         │    └── <...>
         ├── src/
         │    └── <...>
         ├── delivery_lite
         ├── README.md
         └── requirements.json
   ```
   :::

3. Дополните дистрибутив продукта внешними JAR-библиотеками. Используйте для этого
   ранее установленную версию пайплайна `Solution Merger` (DTDS).

   :::{warning}
   Если инсталляция более ранней версии DTDS отсутствует, используйте исходный дистрибутив продукта owned-distrib.zip
   для выполнения шага ["Подготовка окружения компонента Delivery Tools (DTDS)"](#dtds).
   Создайте экземпляр Jenkins job [Solution Merger](../DTDS-utilities/DTDS-solution-merger/R1.3-solution-merger.md) и запустите.
   :::

   По завершении работы `Solution Merger` в репозитории Nexus, указанном в файле настроек `Solution Merger` — ***merger.yml***,
   будет опубликован дистрибутив продукта DOT (`owned` часть которого будет обогащена `party` частью).
   
4. Необходимо распределить полученные артефакты из Nexus в оставшиеся репозитории. Для этого используйте
   ранее установленную версию пайплайна `Solution Unpacker` (DTDS), который автоматически разложит артефакты
   по указанным в [таблице](#1) репозиториям GitLab/Bitbucket и Nexus.

   :::{warning}
   Если инсталляция более ранней версии DTDS отсутствует, используйте исходный дистрибутив продукта owned-distrib.zip
   для выполнения шага ["Подготовка окружения компонента Delivery Tools (DTDS)"](#dtds).
   Создайте экземпляр Jenkins job [Solution Unpacker](../DTDS-utilities/DTDS-solution-unpacker/R1.3-solution-unpacker.md) и запустите.
   :::

   После завершения работы утилиты `Solution Unpacker` нужные артефакты будут успешно размещены
   в соответствующих репозиториях GitLab/Bitbucket и Nexus, указанных в таблице из [первого шага](#1).

## Настройка окружения

### Подготовка окружения компонента Deploy tools (CDJE)

```{include} ../../CDJE/documentation/documents/installation-guide/preparing.md
:start-after: Подготовка окружения
:heading-offset: 2
:relative-docs: ..
:relative-images:
```

{#dtds}
### Подготовка окружения компонента Delivery Tools (DTDS)

```{include} ../../DTDS/documentation/documents/installation-guide/preparing.md
:start-after: Подготовка окружения
:heading-offset: 1
:relative-docs: ..
:relative-images:
```

### Подготовка окружения компонента Build tools (CIJE)

```{include} ../../CIJE/documentation/documents/installation-guide/preparing.md
:start-after: Подготовка окружения
:heading-offset: 1
:relative-docs: ..
:relative-images:
```

### Подготовка окружения компонента AutoInstaller (AENG)

```{include} ../../AENG/documentation/documents/installation-guide/preparing.md
:start-after: Подготовка окружения
:heading-offset: 1
:relative-docs: ..
:relative-images:
```

## Выпуск и подготовка сертификатов

Для функционирования программного продукта не требуется выпуск клиентских или серверных сертификатов.
