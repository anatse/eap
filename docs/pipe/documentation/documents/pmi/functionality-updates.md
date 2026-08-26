
# Поверсионное расширение функциональности

## Версия 1.11.2

+ [Обеспечена поддержка Source Control](../installation-guide/scm-configure.md)

## Версия 1.11.1

+ [Реализованы средства автоматизации, позволяющие сопоставить приложения и группы кластеров Kubernetes](../CDJE-deployment/CDJE-deploy-to-k8s/multiclusters-fp-filters.md) -> "Настройка и управление фильтрацией кластеров из файла multiClusters.json в UI Jenkins";
+ [Добавлена возможность шаблонизации файла multiClusters](../CDJE-deployment/CDJE-deploy-to-k8s/multiclusters-templating.md) -> "Настройка и управление шаблонизацией файла multiClusters.json";
+ [Реализован механизм добавления пользовательских полей в графический интерфейс Jenkins](../user-guide/instructions-cdje.md) -> "Расширение интерфейса пользовательскими полями";
+ [Доработано отображение списка OSE_CLUSTERS в интерфейсе Jenkins job](../CDJE-deployment/CDJE-deploy-to-k8s/multiclusters-fp-filters.md) -> "Настройка и управление фильтрацией кластеров из файла multiClusters.json в UI Jenkins";
+ [Добавление синтетической переменной в файл multiClusters](../CDJE-deployment/CDJE-deploy-to-k8s/k8s_templatizing-manifests.md) -> "Использование переменной `datacenters` для шаблонизации манифестов при различных стратегиях запуска Deploy job";
+ [Оптимизировано скачивание репозиториев на этапе "Получение конфигурации проекта"](../developer-instructions-CIJE/configuration.md);
+ [Добавлено версионирование на этапе "Сборка образов с дистрибутивом"](../developer-instructions-CIJE/configuration.md) -> "Пользовательские типы публикации";

## Версия 1.11.0

+ Добавление YAML формата описания сценариев AutoInstaller:
  + [Реестр сценариев](../developer-instructions-AENG/AENG-scenarios/AENG-scenarios_registry.md);
  + [Базовая инструкция](../developer-instructions-AENG/AENG-scenarios/AENG-scenarios-base-guide.md).
+ [Исправлена недостаточная интеграция точек расширений Ansible с выводом в протокол Jenkins](../CDJE-pipeline-extension-points/develop-ext-point.md)
+ [Реализована поддержка применения скриптов на БД с помощью Liquibase](../CDJE-Liquibase/ext-point-scripts-hub-liq.md)
+ [Реализована возможность настройки версионирования плагинов Maven в Build tools (CIJE)](../developer-instructions-CIJE/configuration.md)
+ [Реализована поддержка ключей в файлах **multiCluster.json** и **environment.json** пайплайном развертывания](../CDJE-deployment/CDJE-deploy-to-k8s/k8s-configurating-deployment-to-k8s.md)
+ [Переписан мигратор на интерпретируемый язык](../CDJE-repositories-management/migration-fp-conf.md)
+ [Добавлена секция "Схемы структур данных" в документ "Детальная архитектура"](../architecture/data-schemas.md)
+ [Добавлена секция "Типовые варианты развертывания" в документ "Диаграммы развертывания"](../deployment-diagrams/typical-deployment.md)

## Версия 1.10.6

+ [Доработка KAFKA_UPDATE_FP](../CDJE-kafka/kafka_update_fp.md) -> Создание кластеров Kafka.

## Версия 1.10.5

+ [Добавлен вывод списка кластеров в содержимое этапа "Ожидание подтверждение запуска" при выполнении Deploy job и Security job](../CDJE-pipeline-guides/jenkins-job-banner.md)
+ Реализована шаблонизация конфигураций, подробнее см. в [ScriptsHub](../CDJE-Liquibase/ext-point-scripts-hub-liq.md#scriptshub) в каталогах, расположенных по пути:
  + `./resources/ru/mycompany/ansible_sources/bash_scripts/multi-cluster-deploy-preparer`;
  + `./resources/ru/mycompany/ansible_sources/bash-scripts/templator`.
+ [Добавлена возможность шаблонизации файла **pipeline.yaml** с использованием Jinja2-синтаксиса](../developer-instructions-CIJE/instructions.md#настройка-динамических-параметров)
+ [Добавлены опции для ускорения развертывания](../CDJE-deployment/CDJE-deploy-to-k8s/R1.2-DryRun-mode-for-deployment-script.md)
+ [Добавлена возможность запуска Deploy job с указанием конкретной версии релиза](../CDJE-pipeline-guides/runPipelineWithVersion.md)
+ [Реализована поддержка CRD](../CDJE-deployment/CDJE-deploy-to-k8s/R1.3-kubectl-deploy.md)
+ [Добавлен механизм повторной попытки подключения к кластеру Kubernetes/OpenShift при сбоях](../CDJE-deployment/CDJE-deploy-to-k8s/k8s-configurating-deployment-to-k8s.md#повторные-попытки-подключения-к-кластеру-при-сбоях)
+ Добавлены пример и инструкция по запуску скриптов в среде исполнения Argo:
  + [Настройка блока distribution](../developer-instructions-CIJE/configuration.md#настройка-блока-distribution);
  + [Точка расширения ARGOCD_PREPARE_MANIFESTS](../CDJE-deployment/CDJE-deploy-to-k8s/git-opt-prepare-extension-point.md).
+ Добавлена возможность расширенного отображения логов `DB_UPDATE`, содержащих чувствительные данные:
  + [Использования скрипта liquibase.sh из ScriptsHub как пример масштабируемого решения на стороне клиента по развертыванию модели базы данных](../CDJE-Liquibase/ext-point-scripts-hub-liq.md);
  + [Расширенное отображение логов с маскировкой чувствительных данных](../CDJE-Liquibase/db_pass.md).
+ [Доработана точка расширения, проверяющая достижимость образов через граничные прокси](../CDJE-deployment/CDJE-deploy-to-k8s/R1.2-DryRun-mode-for-deployment-script.md)
+ [Добавлена возможность импорта параметров из внешних файлов в **environment.json**](../CDJE-config-files-handling/R1.4-separate-environment.md)
+ [Реализована возможность пошагового развертывания ресурсов OpenShift Enterprise с помощью настраиваемых сценариев и фильтров](../CDJE-deployment/CDJE-deploy-to-k8s/R1.3-kubectl-deploy.md)
+ [Обеспечена поддержка фильтрации при удалении ресурсов из Kubernetes/OpenShift с использованием языка JQ](../CDJE-deployment/CDJE-deploy-to-k8s/R1.4-delete-resources-in-k8s.md)
+ [Исправлен процесс импорта ролевых моделей в СПАС с помощью Deploy tools (CDJE)](../CDJE-deployment/CDJE-wildfly.md)

## Версия 1.10.4

Добавлены следующие изменения:
+ [Доработана миграция Helm-чартов](../CDJE-pipeline-extension-points/ext-point-examples/k8s-helm-extension-point.md)
+ [Обеспечена поддержка формата YAML-файлов описания миграций в компоненте Deploy tools (CDJE)](../CDJE-Liquibase/changing-database-using-Liquibase.md)
+ [Добавлена возможность опционального выполнения `liquibase clearCheckSums` перед обновлением БД](../CDJE-Liquibase/clear-checksums.md)
+ [Доработаны механизмы миграции новых версий конвейера](../CDJE-service-job/service-job-expert.md)
+ [Отказ от методов `runSastCx` и `runOSS` при запуске проверок](../developer-instructions-CIJE/instructions.md)                                                 
+ [Доработан механизм очистки проектов Kubernetes/OpenShift](../developer-instructions-AENG/AENG-scenarios/AENG-scenarios-examples-supplied.md)
+ [В рамках автоотката реализована поддержка Helm Rollback](../CDJE-service-job/service-job-expert.md)
+ [Внесены изменения в процедуру пересборки Docker-образов в Solution Merger с учетом особенностей инфраструктуры клиента](../DTDS-utilities/DTDS-solution-merger/docker-handling.md#формирование-ссылок-на-пересобранные-образы)
