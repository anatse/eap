# Схемы структур данных

Раздел содержит примеры основных конфигурационных файлов для компонентов продукта Platform V DevOps Tools (DOT).

## Компонент Deploy tools (CDJE)

### `environment.json`

Основной конфигурационный файл для пайплайна. Данный файл дает возможность управлять общими для всех развертываемых функциональных приложений стендозависимыми параметрами, такими как адреса Nexus, credentials, используемые при развертывании, режимы развертывания, а также дополнительные функциональные возможности, выполненные в виде включаемых/отключаемых параметров.

Файл **environment.json** создается/обновляется в репозитории **common** через Service job после обновления пайплайна (подробнее можно прочитать в документе _Руководство по установке_ в разделе [Выполнение последовательной миграции pipeline, subsystems, common](../installation-guide/installation-CDJE.md#выполнение-последовательной-миграции-pipeline-subsystems-common)).

````{dropdown} environment.json
:class: example

```{include} ../../CDJE/documentation/documents/administration-guide/administration-scenarios.md
:start-after: <!-- start-environment-json -->
:end-before: <!-- end-environment-json -->
```
````

```{admonition}
Подробнее о файле **environment.json** смотрите в документе _Руководство администратора_ в разделе [Администрирование компонента Deploy tools (CDJE)](../administration-guide/administration-scenarios-cdje.md).
```

### `subsystems.json`

Основной конфигурационный файл для устанавливаемых конфигураций функциональных приложений.

Файл **subsystems.json** создается/обновляется в репозитории **common** через Service job после обновления пайплайна (подробнее можно прочитать в документе _Руководство по установке_ в разделе [Выполнение последовательной миграции pipeline, subsystems, common](../installation-guide/installation-CDJE.md#выполнение-последовательной-миграции-pipeline-subsystems-common)).

````{dropdown} subsystems.json
:class: example

```{include} ../../CDJE/documentation/documents/administration-guide/administration-scenarios.md
:start-after: <!-- start-subsystems-json -->
:end-before: <!-- end-subsystems-json -->
```
````

```{admonition}
Подробнее о файле **subsystems.json** смотрите в документе _Руководство администратора_ в разделе [Администрирование компонента Deploy tools (CDJE)](../administration-guide/administration-scenarios-cdje.md).
```

### `subsystems_elk.json`

Файл содержит список конфигураций приложения для Elastic Search (ELK) job (создается из релиза service ветки, если ранее отсутствовал, или перезаписывается). Располагается в репозитории **common**.

````{dropdown} subsystems_elk.json
:class: example

```{include} ../../CDJE/documentation/documents/installation-guide/installation.md
:start-after: <!-- start-subsystems-elk-json -->
:end-before: <!-- end-subsystems-elk-json -->
```
````

```{admonition}
Подробнее о файле **subsystems_elk.json** смотрите в документе _Руководство по установке_ в разделе [Создание ELK job](../installation-guide/installation-CDJE.md#создание-elk-job).
```

### `subsystems_spo.json`

Файл содержит список конфигураций приложения для SPO (специальное программное обеспечение) job (создается из релиза service ветки, если ранее отсутствовал, или перезаписывается). Располагается в репозитории **common**.

````{dropdown} subsystems_spo.json
:class: example

```{include} ../../CDJE/documentation/documents/installation-guide/installation.md
:start-after: <!-- start-subsystems-spo-json -->
:end-before: <!-- end-subsystems-spo-json -->
```
````

```{admonition}
Подробнее о файле **subsystems_spo.json** смотрите в документе _Руководство по установке_ в разделе [Создание SPO job](../installation-guide/installation-CDJE.md#создание-spo-job).
```

### `multiClusters.json`

Конфигурационный файл с описанием кластеров Kubernetes/OpenShift. Располагается в репозитории **common**.

````{dropdown} multiClusters.json
:class: example

```{include} ../../CDJE/documentation/documents/installation-guide/installation.md
:start-after: <!-- start-multiclusters-json -->
:end-before: <!-- end-multiclusters-json -->
```
````

```{admonition}
Подробнее о файле **multiClusters.json** смотрите в документе _Инструкция по развертыванию в Kubernetes/OpenShift_ → Развертывание в Kubernetes/OpenShift → [Заполнение настроек в файле multiclusters.json](../CDJE-deployment/CDJE-deploy-to-k8s/k8s-configurating-deployment-to-k8s.md#заполнение-настроек-в-файле-multiclustersjson).
```

### `version.conf`

Конфигурационный файл для хранения версий используемых компонентов продукта DevOps Tools (DOT) на стенде. Располагается в репозитории **common**.

````{dropdown} versions.conf
:class: example

```{include} ../CDJE-deployment/CDJE-deploy-to-k8s/k8s-configs-setup-and-manifests-arrangement.md
:start-after: <!-- start-version-conf -->
:end-before: <!-- end-version-conf -->
```
````

```{admonition}
Подробнее о файле **version.conf** смотрите в документе _Инструкция по развертыванию в Kubernetes/OpenShift_ → Настройка конфигураций и расположение манифестов в дистрибутиве → [Настройки в файле version.conf](../CDJE-deployment/CDJE-deploy-to-k8s/k8s-configs-setup-and-manifests-arrangement.md#настройки-в-файле-versionconf).
```

### `_migration-rules.yml`

Файл служит для конфигурации миграции данных из дистрибутива **common** в репозиторий **common** для среды (определяет, какие файлы и каким образом мигрировать).

````{dropdown} _migration-rules.yml
:class: example

```{include} ../../CDJE/documentation/documents/administration-guide/administration-scenarios.md
:start-after: <!-- start-migration-rules-yml -->
:end-before: <!-- end-migration-rules-yml -->
```
````

```{admonition}
Подробнее о файле **\_migration-rules.yml** смотрите в документе _Руководство администратора_ → Сценарии администрирования → Администрирование компонента Deploy tools (CDJE) → [Создание или обновление файла _migration-rules.yml в дистрибутиве common](../administration-guide/administration-scenarios-cdje.md#создание-или-обновление-файла-__migration-rulesyml-в-дистрибутиве-common).
```

### `_global.resources.conf`

Конфигурационный файл, содержащий список адресов конечных точек сервисов. Располагается в репозитории **common**.

````{dropdown} _global.resources.conf
:class: example

```{include} ../../CDJE/documentation/documents/installation-guide/installation.md
:start-after: <!-- start-global-resources-conf -->
:end-before: <!-- end-global-resources-conf -->
```
````

```{admonition}
Подробнее о файле **\_global.resources.conf** смотрите в документе _Руководство по установке_ → Установка → Установка компонента Deploy tools → [Настройка глобальных параметров](../installation-guide/installation-CDJE.md#настройка-глобальных-параметров).
```

### `jenkins_ui_deploy.yml`

Файл предназначен для добавления кастомных элементов управления в интерфейс Jenkins в рамках конвейера развертывания (Deploy job).

````{dropdown} jenkins_ui_deploy.yml
:class: example

```{include} ../user-guide/instructions-cdje.md
:start-after: <!-- start-jenkins-ui-deploy-yml -->
:end-before: <!-- end-jenkins-ui-deploy-yml -->
```
````

```{admonition}
Подробнее о файле **jenkins_ui_deploy.yml** смотрите в документе _Руководство пользователя_ → Использование компонента Deploy tools (CDJE) → [Расширение интерфейса пользовательскими полями](../user-guide/instructions-cdje.md#расширение-интерфейса-пользовательскими-полями).
```

## Компонент Delivery Tools (DTDS)

### `merger.yml`

Файл конфигурации Jenkins job, настраивается разработчиком в соответствии с документом _[Руководство прикладного разработчика](../developer-instructions-DTDS/index.md)_.

Файл размещается в репозитории [**config-merger**](../installation-guide/preparing.md#подготовка-окружения-компонента-delivery-tools-dtds).

````{dropdown} merger.yml
:class: example

```{include} ../DTDS-utilities/DTDS-solution-merger/config-exmpl-merger.md
:start-after: <!-- start-merger-yml -->
:end-before: <!-- end-merger-yml -->
```
````

### `environment.yml`

Конфигурационный файл, описывающий используемые репозитории и настройки окружения. Настраивается разработчиком в соответствии с документом _[Руководство прикладного разработчика](../developer-instructions-DTDS/index.md)_.

Файл размещается в репозитории [**config-unpacker**](../installation-guide/preparing.md#подготовка-окружения-компонента-delivery-tools-dtds).

````{dropdown} environment.yml
:class: example

```{include} ../DTDS-utilities/DTDS-solution-unpacker/config-exmpl-unpacker.md
:start-after: <!-- start-environment-yml -->
:end-before: <!-- end-environment-yml -->
```
````

### `config.json`

Файл конфигурации Jenkins job Solution Packer.

Файл размещается в репозитории [**config-packer**](../installation-guide/preparing.md#подготовка-окружения-компонента-delivery-tools-dtds).

````{dropdown} config.json
:class: example

```{include} ../DTDS-utilities/DTDS-solution-packer-page.md
:start-after: <!-- start-config-json -->
:end-before: <!-- end-config-json -->
```
````

```{admonition}
Подробнее о файле **config.json** смотрите в документе [Расширенная инструкция по работе с утилитой Solution packer](../DTDS-utilities/DTDS-solution-packer-page.md).
```

### `artifactRenameRules.csv`

Таблица соответствия координат groupId/artifactId артефактов Solution координатам groupId/artifactId в репозиториях целевого хранилища. Настраивается разработчиком в соответствии с документом [Руководство прикладного разработчика](../developer-instructions-DTDS/index.md)_.


> Файл **artifactRenameRules.csv** необязателен для размещения. Он создается и заполняется в процессе работы самой Jenkins job.

````{dropdown} config.json
:class: example

```{include} ../DTDS-utilities/DTDS-solution-unpacker/R1.3-solution-unpacker.md
:start-after: <!-- start-artifactRenameRules-csv -->
:end-before: <!-- end-artifactRenameRules-csv -->
```
````

## Компонент Build tools (CIJE)

### `common.yml`

Файл декларирует настройки по умолчанию для конфигурационных файлов пользователей (далее **pipeline.yml**). Располагается в корне репозитория **common**.

````{dropdown} common.yml
:class: example

```{include} ../../CIJE/documentation/documents/installation-guide/preparing.md
:start-after: <!-- start-common-yml -->
:end-before: <!-- end-common-yml -->
```
````

```{admonition}
Подробнее о файле **common.yml** смотрите в документе _Руководство по установке_ → Подготовка окружения → [Подготовка окружения компонента Build tools (CIJE)](../installation-guide/preparing.md#подготовка-окружения-компонента-build-tools-cije).
```

### `pipeline.yml`

Файл содержит конфигурацию для управления процессом сборки дистрибутива в библиотеке _ufs-pipeline_. Включает настройки инструментов сборки, реквизиты дистрибутива, адреса и параметры доступа для загрузки, описание подключения и сборки компонентов, параметры сборки Docker-образов, описание зависимостей дистрибутива, а также настройки расширений. Дополнительно файл может быть параметризирован переменными окружения.

````{dropdown} pipeline.yml
:class: example

```{include} ../developer-instructions-CIJE/configuration.md
:start-after: <!-- start-pipeline-yml -->
:end-before: <!-- end-pipeline-yml -->
```
````

```{admonition}
Подробнее о файле **pipeline.yml** смотрите в следующих разделах:
- Документ _Руководство по установке_ → Подготовка окружения → [Подготовка окружения компонента Build tools (CIJE)](../installation-guide/preparing.md#подготовка-окружения-компонента-build-tools-cije);
- Документ _Руководство прикладного разработчика_ → Подключение и конфигурирование → [Конфигурирование пайплайна (pipeline.yml)](../developer-instructions-CIJE/configuration.md#конфигурирование-пайплайна-pipelineyml).
```

### `settings.xml`

Файл предназначен для настройки дополнительных HTTP-заголовков и параметров аутентификации, используемых для выгрузки артефактов из Maven-репозиториев Nexus.

````{dropdown} settings.xml
:class: example

```{include} ../developer-instructions-CIJE/first-application-development.md
:start-after: <!-- start-settings-xml -->
:end-before: <!-- end-settings-xml -->
```
````

```{admonition}
Подробнее о файле **settings.xml** смотрите в следующих разделах:
- Документ _Руководство прикладного разработчика_ → Разработка первого приложения с использованием программного компонента → [Пример создания settings.xml](../developer-instructions-CIJE/first-application-development.md#пример-создания-settingsxml);
- Документ _Работа с конфигурационными файлами_ раздел [Настройка settings.xml](../CDJE-config-files-handling/settings-file.md).
```

### `.npmrc`

Файл конфигурации npm для работы с приватными репозиториями и повышения надежности установки зависимостей.

````{dropdown} .npmrc
:class: example

```{include} ../developer-instructions-CIJE/first-application-development.md
:start-after: <!-- start-npmrc -->
:end-before: <!-- end-npmrc -->
```
````

```{admonition}
Подробнее о файле **.npmrc** смотрите в документе _Руководство прикладного разработчика_ → Разработка первого приложения с использованием программного компонента → [Пример создания .npmrc](../developer-instructions-CIJE/first-application-development.md#пример-создания-npmrc).
```

## Компонент AutoInstaller (AENG)

### Сценарий развертывания

Файл формата _.json_, описывающий шаги установки функциональных приложений, их последовательность и ссылки на параметры.

По умолчанию это файл **tasks.json**, располагающийся в корне инсталляционного пакета. Изменить путь к файлу сценария можно указав в настройках Jenkins job секции **Properties Content** переменную `scenarioFile=./путь_к_файлу.json`.

````{dropdown} Пример сценария
:class: example

```{include} ../developer-instructions-AENG/AENG-scenarios/AENG-scenarios-base-guide.md
:start-after: <!-- start-scenario -->
:end-before: <!-- end-scenario -->
```
````

```{admonition}
Подробнее о сценариях смотрите в документе _Руководство прикладного разработчика компонента AutoInstaller (AENG)_ в разделе [Разработка пользовательских сценариев](../developer-instructions-AENG/AENG-scenarios/AENG-developer-guide_scenarios.md).
```

### `installer.properties (installer.yaml)`

Файл содержит параметры для сценария развертывания и может быть в формате *.properties* или *.yaml*.

Ниже приведены примеры структуры файла обоих форматов:

`````{md-tab-set}
````{md-tab-item} installer.properties
```properties
    some.key=value
```
Комментарии поддерживаются в формате: `#комментарий`.
````

````{md-tab-item} installer.yaml
```yaml
    some:
        key: value
```
Комментарии поддерживаются в формате: `#комментарий`.
````
`````

```{admonition}
Подробнее о файле **installer.properties** (**installer.yaml**) смотрите в следующих разделах:
- Документ _Руководство прикладного разработчика компонента AutoInstaller (AENG)_ → Разработка пользовательских сценариев → Базовая инструкция → [Хранение параметров сценария в отдельном файле параметров](../developer-instructions-AENG/AENG-scenarios/AENG-scenarios-base-guide.md#хранение-параметров-сценария-в-отдельном-файле-параметров);
- Документ _Руководство пользователя_ → Настройка приложения → [Параметры настройки компонента AutoInstaller (AENG)](../user-guide/settings.md#параметры-настройки-компонента-autoinstaller-aeng);
- Документ _Руководство прикладного разработчика компонента AutoInstaller (AENG)_ → Разработка пользовательских сценариев → Продвинутая инструкция → [Шаблонизация `installer.properties`](../developer-instructions-AENG/AENG-scenarios/AENG-scenarios-advanced-instruction.md#шаблонизация-installerproperties).
```

### `secrets.properties (secrets.yaml)`

Файл, как и [installer.properties (installer.yaml)](#installerproperties-installeryaml), содержит параметры для сценария развертывания, но зашифровывается ansible-vault или openssl aes-256-cbc. Пароль для его расшифровки нужно передать параметром одним из доступных способов (рекомендуемый — аргументы запуска).

Может быть в формате *.properties* или *.yaml*. Ниже приведены примеры структуры файла обоих форматов:

`````{md-tab-set}
````{md-tab-item} secrets.properties
```properties
    some.key=value
```
Комментарии поддерживаются в формате: `#комментарий`.
````

````{md-tab-item} secrets.yaml
```yaml
    some:
        key: value
```
Комментарии поддерживаются в формате: `#комментарий`.
````
`````

```{admonition}
Подробнее о файле **secrets.properties** (**secrets.yaml**) смотрите в следующих разделах:
- Документ _Руководство прикладного разработчика компонента AutoInstaller (AENG)_ → Разработка пользовательских сценариев → Базовая инструкция → [Хранение параметров сценария в отдельном файле параметров](../developer-instructions-AENG/AENG-scenarios/AENG-scenarios-base-guide.md#хранение-параметров-сценария-в-отдельном-файле-параметров);
- Документ _Руководство прикладного разработчика компонента AutoInstaller (AENG)_ → Разработка пользовательских сценариев → Дополнительные возможности → [Файл скрытых параметров](../developer-instructions-AENG/AENG-scenarios/AENG-dopolnitel_nye-vozmojnosti.md#файл-скрытых-параметров).
```

### Реестр сценариев (опционально)

Файл в формате _.json_, содержащий описание списка сценариев и параметров для их запуска.

````{dropdown} Пример сценария
:class: example

Структура файла реестра:

```{include} ../developer-instructions-AENG/AENG-scenarios/AENG-scenarios_registry.md
:start-after: <!-- start-scenarios-registry -->
:end-before: <!-- end-scenarios-registry -->
```

Пример файла реестра:

```{include} ../CDJE-deploy-job/R1.1-agent-installation-for-deploy-job.md
:start-after: <!-- start-scenarios-registry -->
:end-before: <!-- end-scenarios-registry -->
```
````

```{admonition}
Подробнее о реестре сценариев смотрите в документе _Руководство прикладного разработчика компонента AutoInstaller (AENG)_ → Разработка пользовательских сценариев → [Реестр сценариев](../developer-instructions-AENG/AENG-scenarios/AENG-scenarios_registry.md).
```
