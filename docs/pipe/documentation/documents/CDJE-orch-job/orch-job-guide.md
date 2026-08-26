# Инструкция по работе с Orchestration job

## Создание новой Orchestration job

Orchestration job создается по аналогии с Deploy job, процесс создания которой описан в разделе "Создание Deploy job" [руководства по установке](../installation-guide/installation.md).
Отличие состоит в том, что в при настройке Jenkins job в секции **General** вместо `deploy-fpi.groovy` требуется указать `deploy-fpi-orch.groovy`.

После первого запуска без параметров произойдет реконфигурация Jenkins job и в UI появятся все необходимые параметры.

## Конфигурирование

Конфигурация Orchestration job задается в файле OrchJob.json.
Этот файл должен находиться в корне commom-репозитория на среде исполнения компонента Deploy tools (CDJE) и его можно использовать как есть, ничего в нем не настраивая.
Если файл по каким-то причинам отсутствует в commom-репозитории, его шаблон можно взять из репозитория пайплайна из ветки **release_orch/<номер_версии>** и положить в commom-репозитории.

Файл конфигурации состоит из трех блоков: `commomParams`, `commonInputs` и `tasks`.
В значение любого поля можно подставить любую groovy-конструкцию через `${}`, как приведено в примерах ниже.

### Блок `commonParams`

Блок содержит общие настройки, такие как сервер Docker Registry и Jenkins Credentials для доступа к нему.

### Блок `commonInputs`

Блок описывает поля ввода для задания входных данных. Представляет собой массив блоков вида:

```json
   {
      "type": "script",                                          // обязательное поле, принимает значения stringParam, chooseParam, boolean и script
      "name": "clusterToken",                                    // обязательное поле, имя поля
      "value" :"${ui_getOseClusterToken()}",                     // значение
      "referencedParameters": "configDir, cluster",              // параметры, от которых зависит данный параметр
      "description": "кластер OpenShift из multicluster файла"   // описание
   }
```

### Блок `tasks`

Блок описывает выполняемые задачи.

Каждой задаче соответствует галочка в интерфейсе запуска Jenkins job и каждая задача связана с определенным набором полей `commonInputs`, из которых она принимает входные данные.

Блок `tasks` состоит из подблоков вида:

```json
   "Plug to Istio CP": {
      "description": "Подключение к Istio CP",                            // название задачи
      "callMethod": "function_plugIstioCP",                               // groovy-скрипт, который должен запускаться
      "methodParams": {                                                   // входные параметры
         "plugToIstioCP": "${plug_to_istio_cp}",
         "listAllProjectsInIstioCP": "${list_all_projects_in_istio_cp}",
         "namespaces": "${namespaces_fp}",
         "clusterApi": "${clusterApi.replace(',','')}",
         "oseTokenCred": "${clusterToken.replace(',','')}"
      }
   }
```

Входные параметры, приведенные в поле `methodParams` передаются скрипту, указанному в `callMethod`, в виде хеш-массива (Map), ключами в котором являются имена полей, значениями — значения.

## Описание задач

Для Orchestration job предусмотрены следующие сценарии работы (в дальнейшем их список будет расширяться):
- "Plug to Istio CP" / "Plug to Synapse Service Mesh CP", "Unplug from Istio CP" / "Unplug from Synapse Service Mesh CP" — массовые операции с Control Plane Istio / Synapse Service Mesh. Описана в инструкции [Массовые операции с Control Plane Istio и Synapse Service Mesh](orch-job-control-plane.md).
- "IMAGE PULL SECRET" — создание в проекте секрета для pull образов контейнеров. Pull secret credentials задается в orchJob.json в `commonParams.oseImagePullSecretCredId`; namespace, в котором создавать pull secret — в UI, в поле `namespace_fp`.
- "Thread Dump", "Head Dump" — заходит внутрь заданного контейнера заданного pod, снимает Java Thread Dump или Head Dump. Сохраняет артефакт `${pod}.tar`, содержащий Dump. Входные данные задаются в полях `namespace_sa`, `pod_id`, `container_id`.
- "Jenkins-CD-Role" — выдача роли Jenkins-cd. 
