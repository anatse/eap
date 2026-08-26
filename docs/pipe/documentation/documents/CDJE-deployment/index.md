---
group: Дополнительные инструкции Deploy tools (CDJE)
info:
  cybersec_check_required: false
  visibility_zones: [full]
---

# Инструкции по развертыванию приложений в различные среды

## Содержание

+ [Развертывание в Kubernetes/OpenShift](CDJE-deploy-to-k8s.md)
  + [Настройка конфигураций и расположение манифестов в дистрибутиве](CDJE-deploy-to-k8s/k8s-configs-setup-and-manifests-arrangement.md)
    + [Подготовка дистрибутива с поддержкой интеграции с SecMan (hashicorp)](CDJE-deploy-to-k8s/preparation-of-a-distribution-with-Secman-integration-support.md)
    + [Настройка экранирования](CDJE-deploy-to-k8s/frontend.md)
  + [Шаблонизация манифестов](CDJE-deploy-to-k8s/k8s_templatizing-manifests.md)
  + [Настройка и управление шаблонизацией файла multiClusters.json](CDJE-deploy-to-k8s/multiclusters-templating.md)
  + [Настройка и управление фильтрацией кластеров из файла multiclusters.json в UI Jenkins](CDJE-deploy-to-k8s/multiclusters-fp-filters.md)
  + [Типовые практики/рекомендации](CDJE-deploy-to-k8s/typical-practices.md)
  + [Развертывание в Kubernetes/OpenShift](CDJE-deploy-to-k8s/k8s-configurating-deployment-to-k8s.md)
  + [Выборочная установка приложений](CDJE-deploy-to-k8s/configs-description-for-selective-ear-deployment.md)
  + [Пример шаблонов генерации Istio-конфигураций для открытия портов к БД](CDJE-deploy-to-k8s/k8s-example-template-istio-manifests-for-open-ports-db.md)
  + [Использование плавного развертывания в Kubernetes/OpenShift](CDJE-deploy-to-k8s/R1.1-per-cod-deployment.md)
  + [Механизм автоматического отката установки в OpenShift](CDJE-deploy-to-k8s/R1.2-K8s-deployment-auto-rolback.md)
  + [Поддержка возможности использования технологии Helm Charts](CDJE-deploy-to-k8s/R1.3-helm-charts.md)
  + [Установка при помощи утилиты kubectl](CDJE-deploy-to-k8s/R1.3-kubectl-deploy.md)
  + [Удаление ресурсов из Kubernetes/OpenShift](CDJE-deploy-to-k8s/R1.4-delete-resources-in-k8s.md)
  + [Поддержка версионирования конфигурационных файлов компонента Deploy tools (CDJE) в пользовательских дистрибутивах](CDJE-deploy-to-k8s/api-version.md)
  + [Поддержка работы нескольких Удостоверяющих Центров Сертификации SberCA](CDJE-deploy-to-k8s/R1.2-multiroot-support-for-certification-authority.md)
  + [Установка в Kubernetes/OpenShift с покластерной выгрузкой в Реестр сервисов/APIM](CDJE-deploy-to-k8s/R1.6-openshift-rollout-with-apim-and-sr-configurations-only-by-selected-clusters)
  + [Использование режима DryRun для скрипта развертывания](CDJE-deploy-to-k8s/R1.2-DryRun-mode-for-deployment-script.md)
  + [Точка расширения ARGOCD_PREPARE_MANIFESTS](CDJE-deploy-to-k8s/git-opt-prepare-extension-point.md)
+ [Развертывание на сервер приложений WildFly](CDJE-wildfly.md)
+ [Развертывание на WebSphere Application Server (WAS)](CDJE-WAS.md)
  + [Описание конфигурационных файлов создания ресурсов на WAS](CDJE-WAS/WAS-configs-security-job.md)                                        
  + [WAS ресурсы: описание конфигурационных файлов создания ресурсов на WAS](CDJE-WAS/WAS-resources.md)                                      
  + [Типы развертывания приложений на WAS](CDJE-WAS/WAS-rollout-types.md)
    + [Плавное развертывание на WAS](CDJE-WAS/WAS-rollout.md)
  + [Механизм автоматического отката развертывания](CDJE-WAS/VM-WAS-auto-rollback.md)
  + [Как учитывать состояние серверов в FPRT при авто-откате в процессе плавного развертывания WAS](CDJE-WAS/R1.5-zovo-state-accounting.md)
+ [Развертывание на виртуальную машину или сервер](CDJE-any_apps.md)
  + [Развертывание приложения на VM (ANY_APPS)](CDJE-any_apps/any_apps.md)
  + [Настройка интеграции с HashiCorp для развертывания на VM master-SSD](CDJE-any_apps/vm-configuration.md)
  + [Удаление ресурсов из VM](CDJE-any_apps/R1.6-delete-resources-in-vm.md)
