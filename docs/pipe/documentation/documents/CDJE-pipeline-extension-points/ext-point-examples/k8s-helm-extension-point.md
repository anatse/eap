# 4.5. Управление процессом развертывания Helm-чартов в Kubernetes/OpenShift

Точка расширения позволяет гибко управлять процессом развертывания Helm-чартов в Kubernetes/OpenShift. Она предоставляет возможность настраивать параметры, фильтровать чарты и использовать различные режимы выполнения.

Конфигурация точки расширения включает в себя настройки запуска скрипта и описание необходимых переменных.
В конфигурации представлены отдельные скрипты для различных режимов выполнения сценария развертывания:
- `run` — для обычного запуска точки расширения
- `dryrun` — для запуска вместе со сценарием `DRY_RUN` или `DRY_RUN_ONLY`
- `rollback` — скрипт для выполнения процедуры отката, после неудачного развертывания
Описание режим запуска дано далее в разделе [Режимы запуска](#454-режимы-запуска)

## 4.5.1. Подключение

В environment.json необходимо объявить (модуль) точку расширения [pipeline_extensions](../resources/helm_deploy_core/helm_deploy_core.yaml).
Файл конфигурации можно разместить в common репозитории и объявить ссылку на него, например:

```json
{
  "pipeline_extensions": {
    "HELM_DEPLOY_CORE": {
      "$ref": "includes/helm_deploy_core.yaml",
      "enable": true,
      "description": "Установка HELM релизов",
      "visible": true,
      "extend": {
        "instead": [
          "START_DEPLOY"
        ]
      },
      "withJobs": [
        "deploy"
      ],
      "failJobOnError": true,
      "whenSelected": []
    }
  }
}
```

## 4.5.2. Описание параметров

Общие параметры для всех секций вынесены в общий блок `parameters` конфигурации точки расширения:

```json
{
  "parameters": {
    "CHARTS": "{{ applications.keys() | join(' ') }}",
    "CHART_FILTER_REGEX": ".",
    "RELEASE_NAME_TEMPLATE": "{{ releaseNameTemplate | default('%s') }}",
    "GENERATED_VALUES": "{%- set generated_values_array=[pwd + '/values/$currentCluster/global-values-base-template.yaml'] -%}{{ generated_values | join(' ') }}",
    "CONSTANT_VALUES": "{%- set constants_values_array=[distr_unpack_dir + '/package/conf/constants/helm/values.yaml', distr_unpack_dir + '/package/conf/constants/helm/$chart/values.yaml'] -%}{{ constants_values | join(' ')}}",
    "USER_VALUES": "{%- set user_values_array=fpConfig.customValuesMasks.split(',') if fpConfig.customValuesMasks is defined else [distr_unpack_dir + '/package/conf/helm/values.yaml', fp_repo + '/conf/helm/values.yaml',fp_repo + '/conf/helm/application/$chart/values.yaml'] -%}{{ user_values | join(' ') }}",
    "VALUES_MASKS": "{{ ( generated_values_array | list + user_values_array | list + constants_values_array | list ) | join(' ') }}",
    "COMMON_SCRIPTS_DIR": "{{ pipeline_repo }}/resources/ru/mycompany/ansible_sources/bash_scripts",
    "CHARTS_DIR": "{{ distr_unpack_dir }}/package/conf/helm/application"
  }
}
```

- `CHARTS` — Список чартов, которые будут установлены. Извлекается из секции applications в distrib.yaml.
- `CHART_FILTER_REGEX` — (опционально) Регулярное выражение для фильтрации чартов.
- `RELEASE_NAME_TEMPLATE` — Шаблон имени релиза. Вместо `%s` будет подставлено имя устанавливаемого чарта. По умолчанию — имя чарта.
  Например, есть чарты: **chart1**, **chart2**.
  При использовании шаблона `dev-%s-{{ release.version }}` чарты будут установлены с именами релизов: **dev-chart1-r123**, **dev-chart2-r123**. По умолчанию имя релиза равняется имени директории с чартом.
- `GENERATED_VALUES` — Установка jinja переменной `generated_values_array`, которая содержит список (в порядке приоритета) сгенерированных из окружения values файлов
- `CONSTANT_VALUES` — Установка jinja переменной `constants_values_array`, которая содержит список (в порядке приоритета) constant values (если используются)
- `USER_VALUES` — Установка jinja переменной `user_values_array`, содержащая список (в порядке приоритета) пользовательских values (если определены) или стандартных values.yaml, которые были смигрированы в репозиторий конфигурации приложения.
- `VALUES_MASKS` — Итоговый список (в порядке приоритета) всех values, которые будут использованы для установки чарта.
- `COMMON_SCRIPTS_DIR` — Директория в которой лежат вспомогательные скрипты.
- `CHARTS_DIR` — Директория с чартами в которую распаковывается дистрибутив.

:::{note}
Если конфигурация подключена с использованием include, то парамеры можно переопределить на уровне определения конфигурации точки расширения в environment.json
:::

### Пример: Раздельная установка Istio и остальных чартов

Часто возникает необходимость устанавливать чарт Istio отдельно от остальных. Для этого создаются две точки расширения с различными фильтрами.
Развертывание чарта с Istio:

```json
{
  "parameters": {
    "CHARTS": "{{ applications.keys() | select('match', '^istio$') | list | join(' ') }}"
  }
}
```

В этом случае из всего списка applications будут выбраны попадающие под regexp маску `^istio$`

Развертывание остальных чартов:

```json
{
  "parameters": {
    "CHARTS": "{{ applications.keys() | reject('match', '^istio$') | list | join(' ') }}"
  }
}
```
В этом случае из всего списка applications будут выбраны все, кроме попадающих под regexp маску `^istio$`

## 4.5.3. Использование сгенерированных из окружения `values`

В базовой конфигурации есть секция с копированием `values` с переменными, сгенерированными из окружения:

```yaml
    - role: '{{common_scripts_dir}}/copy'
      variables:
        file_list:
          - source: '{{ pipeline_repo }}/resources/ru/mycompany/extensions_source/resources/k8s/helm/global-values-base-template.yaml'
            target: '{{ pwd }}/values/%{ inventory_hostname }%/'
            template: true
```

Среди этих переменных есть параметры из `multiClusters.json`, CONF-файлов с `global`,
параметры из Jenkins job (например номер сборки или имя пользователя, запустившего сборку) и различные параметры из `environment.json`.

Если использование этих переменных не требуется, секцию нужно удалить.

## 4.5.4. Режимы запуска

Общее описание точек расширения доступно по ссылке: [Разработка модулей для компонента Deploy tools (CDJE)](../develop-ext-point.md)

### Режим run

Это основной режим установки чартов. Выполняется при обычном запуске.
Дополнительные параметры:

```json
{
  "COMMON_ARGS": "--install --wait --wait-for-jobs {{ '--timeout=' + helm.timeout if helm is defined and helm.timeout is defined else '' }} {{ '--no-hooks' if helm is defined and helm.hooks_enabled is defined and helm.hooks_enabled == false else '' }} {{ '' if helm is defined and helm.crd_enabled is defined and helm.crd_enabled == true else '--skip-crds' }}",
  "RUN_TEST": "{{ 'false' if helm is defined and helm.tests_enabled is defined and helm.tests_enabled == false else 'true' }}"
}
```

- `COMMON_ARGS` — Аргументы запуска утилиты helm. Для обратной совместимости со сценарием развертывания `HELM_DEPLOY` реализованы условия для выполнения хуков, загрузки CRD и установки таймаута на ожидание.
- `RUN_TEST` — Опция для запуска команды `helm test` после развертывания чарта. Для обратной совместимости со сценарием развертывания `HELM_DEPLOY` параметр привязан к параметру из environment.json `helm.tests_enabled`.

Что делает скрипт: 
- Находит нужные values-файлы согласно маске ([параметр](#452-описание-параметров) `VALUES_MASKS`);
- Строит зависимости чартов с помощью `helm dependency`;
- Устанавливает выбранные чарты параллельно ([параметр](#452-описание-параметров) `CHARTS` и `CHART_FILTER_REGEX`) чартов с именами релизов соответствующих [шаблону](#452-описание-параметров) `RELEASE_NAME_TEMPLATE`;
- Ждет завершения установки. За ожидание отвечает аргумент `--wait` в `COMMON_ARGS` и аргумент `--timeout`, если определен;
- При необходимости выполняет helm test;
- Сохраняет информацию о релизе для DynamicInventory
- Генерация отчета для DynamicInventory (функция `generate_dynamic_inventory_helm_release_info`).

### Режим DryRun

Данный режим запустится при дополнительном выборе сценария `DRY_RUN` или `DRY_RUN_ONLY`
Отличия от run:

- Добавлен аргумент `--dry-run=server` в параметре `COMMON_ARGS`.
- Не генерируется отчет для DynamicInventory.
- Выполняется helm lint для проверки чартов.

### Режим rollback

:::{important}
Для использования отката необходимо включить `"envRollback": "true"` в `environment.json`. Подробнее: [Автоматический перезапуск установки на основе последней стабильной версии в случае ошибки](../../CDJE-pipeline-guides/R1.9.1-autoRollback.md)
:::

Как работает:
- В случае ошибки установки запускается новая Jenkins job.
- Точка расширения работает в режиме rollback.
- Из резервной копии извлекается номер ревизии.
- Выполняется `helm rollback` всех чартов на последнюю успешную ревизию.

Данный режим будет выполнен вместо режима run, если запущен автооткат (с выбранным сценарием `AUTO_ROLLBACK_*`).

:::{important}
Откат будет выполнен для **всех чартов** в дистрибутиве для сохранения консистентного состояния нескольких чартов в составе дистрибутива.
Откат будет выполнен не на предыдущую ревизию, а на ту, которая была сохранена при последней успешной [установке дистрибутива](#режим-run).
:::

:::{warning}
Для корректного отката необходимо хотя бы один раз успешно развернуть чарты.
:::

## 4.5.5. Использование `helmfile`

`helmfile` — инструмент, который позволяет упрощать и структурировать управление множеством чартов `Helm`. В контексте автоматизированного CD процесса, реализованного с помощью `CDJE`, `Helmfile` используется для организации стадий развертывания и контроля зависимостей между компонентами.
Базовая конфигурация точки расширения:
- [для установки](../resources/helm_deploy_core/helmfile_deploy_core.yaml);
- [для удаления](../resources/helm_deploy_core/helmfile_undeploy_core.yaml).

### Описание параметров

| Параметр             | Значение по умолчанию                                                                                                                                                                                                                                                                                                                             | Описание                                                                                                                                                                                                                        |
|:---------------------|:--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|:--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `HELMFILE`           | `{{ distr_unpack_dir }}/package/conf/helm/helmfiles/helmfile.gotmpl`                                                                                                                                                                                                                                                                              | Путь до исполняемого `helmfile`                                                                                                                                                                                                 |
| `GENERATED_VALUES`   | `{%- set generated_values_array=[pwd + '/values/$currentCluster/global-values-base-template.yaml'] -%}{{ generated_values \| join(' ') }}`                                                                                                                                                            | Установка jinja переменной `generated_values_array`, которая содержит список (в порядке приоритета) сгенерированных из окружения values файлов                                                                                  |
| `CONSTANT_VALUES`    | `{%- set constants_values_array=[distr_unpack_dir + '/package/conf/constants/helm/values.yaml', distr_unpack_dir + '/package/conf/constants/helm/$chart/values.yaml'] -%}{{ constants_values \| join(' ')}}`                                                                                                                                      | Установка jinja переменной `constants_values_array`, которая содержит список (в порядке приоритета) constant values (если используются)                                                                                         |
| `USER_VALUES`        | `{%- set user_values_array=fpConfig.customValuesMasks.split(',') if fpConfig.customValuesMasks is defined else [distr_unpack_dir + '/package/conf/helm/values.yaml', fp_repo + '/conf/helm/values.yaml',fp_repo + '/conf/helm/application/$chart/values.yaml', distr_unpack_dir + '/package/conf/distrib.yml'] -%}{{ user_values \| join(' ') }}` | Установка jinja переменной `user_values_array`, содержащая список (в порядке приоритета) пользовательских values (если определены) или стандартных values.yaml, которые были смигрированы в репозиторий конфигурации приложения |
| `VALUES_MASKS`       | `{{ ( generated_values_array \| list + user_values_array \| list + constants_values_array \| list ) \| join(' ') }}`                                                                                                                                                                                                                              | Итоговый список (в порядке приоритета) всех values, которые будут использованы для установки чарта                                                                                                                              |
| `COMMON_SCRIPTS_DIR` | `{{ pipeline_repo }}/resources/ru/mycompany/extensions_source/cmd`                                                                                                                                                                                                                                                                                     | Директория в которой лежат вспомогательные скрипты                                                                                                                                                                              |

### Общее описание

Использование `helmfile` позволяет:
- описывать несколько релизов в одном файле или нескольких файлах (для сложных проектов);
- управлять порядком развертывания;
- поддерживать раздельную логику для разных этапов развертывания;
- использовать различные настройки развертывания для каждого чарта.

### Параметризация `helmfile`

Во время выполнения Deploy job можно сгенерировать `values` файл с переменными из окружения или воспользоваться поиском `values` файлов по маскам.

В точке расширения доступны переменные с различными `values`:
* `currentCluster` — имя кластера для установки (из файла `multiClusters.json`);
* `GENERATED_VALUES_PATH` — абсолютный путь до директории с `values`, сгенерированными пайплайном `CDJE`;
* `CUSTOM_VALUES_PATHS` — список `values` для `helm` в виде `-f values.yaml -f path/to/values/some-values.yaml`.

Пример использования переменных в `helmfile`:
```yaml
releases:
  - name: empty-test-chart
    chart: ../application/empty-test-chart
    values:
      {{- if env "currentCluster" }}
      - '{{ env "WORKSPACE" }}/values/{{ env "currentCluster" }}/global-values-base-template.yaml'
      {{- end }}
      {{- $customValues := split "-f " (env "CUSTOM_VALUES_PATHS") }}
      {{- range $customValues }}
        {{- if . }}
      - {{ env "WORKSPACE" }}/{{ . }}
        {{- end }}
      {{- end }}
```

:::{important}
При использовании Go-шаблонизации в `helmfile` необходимо использовать расширение `.gotmpl`.
:::

### Настройка порядка развертывания при помощи `helmfile`

`helmfile` позволяет управлять стадиями развертывания Kubernetes-приложений через разделение конфигураций на этапы. Существует два подхода к организации стадий:
* Монолитный подход — все релизы в одном файле с явными зависимостями;
* Разделенный подход — использование отдельных файлов для предварительных/заключительных этапов.

#### Пример

Развертывание выполняется для следующих компонентов:
- `istio`
- `chart1`
- `chart2`
- `chart3`
- `chart4`

Требуется развернуть `istio` на первой стадии, основные чарты — на второй стадии, и в самом конце компонент `chart4`.

##### Монолитный подход

Все компоненты описываются в одном файле с явным указанием зависимостей через поле `needs`. `helmfile` автоматически соблюдает порядок развертывания на основе зависимостей.

Пример конфигурации для реализации сценария:

`helmfile.yaml`
```yaml
releases:
- name: post-installation
  chart: ../application/chart4
  needs:
  - chart1
  - chart2
  - chart3

- name: app-chart1
  chart: ../application/chart1
  needs:
  - istio
- name: app-chart2
  chart: ../application/chart2
  needs:
    - istio
- name: app-chart3
  chart: ../application/chart3
  needs:
    - istio

- name: istio
  chart: ../application/istio
```

##### Разделенный подход

Развертывание разбивается на три этапа:
- предварительные шаги (`stage-before.yaml`) — установка базовых компонентов (например, `istio`);
- основные шаги (`stage-main.yaml`) — развертывание основных сервисов, зависящих от базовых;
- заключительные шаги (`stage-after.yaml`) — развертывание сервисов, которые должны быть запущены в самом конце.

Пример конфигурации `stage-before.yaml`:
```yaml
releases:
- name: istio
  chart: ../application/istio
```

Пример конфигурации `stage-main.yaml`:
```yaml
releases:
- name: chart1
  chart: ../application/chart1
- name: chart2
  chart: ../application/chart1
- name: chart3
  chart: ../application/chart1
```

Пример конфигурации `stage-after.yaml`:
```yaml
releases:
- name: chart34
  chart: ../application/chart4
```

Но для такой конфигурации требуется `helmfile.yaml`, который будет содержать запуск всех шагов:
```yaml
helmfiles:
  - path: ./helmfiles/stage-before.yaml
  - path: ./helmfiles/stage-main.yaml
  - path: ./helmfiles/stage-after.yaml
```
