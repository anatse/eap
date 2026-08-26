# Настройка и управление шаблонизацией файла multiClusters.json

Данная функциональность позволяет динамически генерировать набор кластеров в **multiClusters.json** из файла-шаблона.
Такой подход позволяет гибко производить конфигурирование большого набора кластеров.

:::{note}
Доступно с версии DOT 1.11.1.
:::

## Подготовка шаблона

Для шаблонизации необходимо использовать заранее подготовленный шаблон **multiclusters_template.j2**,
который должен быть расположен в репозитории **common** в той же директории, где находится **multiClusters.json** (при наличии).
Список кластеров можно задать в виде отдельной переменной в **environment.json** (название переменной может быть любым,
например, `openshiftClusterName`).

Чтобы сохранить возможность использования в **multiClusters.json** параметров из репозитория функционального приложения,
необходимо добавить альтернативные плейсхолдеры вида `[%  %]` и `%{ }%`,
они являются заменой оригинальных плейсхолдеров `{% %}` и `{{ }}` соответственно. На этапе реконфигурации Jenkins job
будут раскрыты плейсхолдеры вида `[%  %]` и `%{ }%`, а `{% %}` и `{{ }}` останутся нераскрытыми.

Для сохранения обратной совместимости при отсутствии файла **multiclusters_template.j2** в нужной директории,
реконфигурация Jenkins job происходит без изменений.

Пример заполнения **multiclusters_template.j2**:

```jinja
{
  "datacenters": {
[% for cluster in configEnv.openshiftClusterName %]
    "%{cluster}%": {
       "openshiftSATokenCred": "{% if fpConfig.openshiftProjects is defined and fpConfig.openshiftProjects['%{cluster}%'] is defined %}{% if fpConfig.openshiftProjects['%{cluster}%'].openshiftSATokenCred is defined %}{{ fpConfig.openshiftProjects['%{cluster}%'].openshiftSATokenCred }}{% elif fpConfig.openshiftProjects['%{cluster}%'].jenSecmanCredId is defined and fpConfig.openshiftProjects['%{cluster}%'].jenSecmanPath is defined %}{{ 'hashicorp:'+fpConfig.openshiftProjects['%{cluster}%'].jenSecmanCredId+':'+fpConfig.openshiftProjects['%{cluster}%'].jenSecmanPath }}{% else %} 'hashicorp' {% endif %}{% else %} '' {% endif %}",
       "openshiftProjectName": "{% if fpConfig.openshiftProjects is defined and fpConfig.openshiftProjects['%{cluster}%'] is defined %}{% if fpConfig.openshiftProjects['%{cluster}%'].name is defined %}{{ fpConfig.openshiftProjects['%{cluster}%'].name }}{% else %} '' {% endif %}{% else %} '' {% endif %}",
       "openshiftGeoDomain": "{% if fpConfig.openshiftProjects is defined and fpConfig.openshiftProjects['%{cluster}%'] is defined %}{% if fpConfig.openshiftProjects['%{cluster}%'].openshiftGeoDomain is defined %}{{ fpConfig.openshiftProjects['%{cluster}%'].openshiftGeoDomain }}{% else %} '' {% endif %}{% else %} '' {% endif %}"
    }[% if not loop.last %],[% endif %]
[% endfor %]
  }
}
```

где `openshiftClusterName` — переменная в виде массива, заданная в **environment.json**:

```json
{    
    "openshiftClusterName": [
        "host1.k8s.segment",
        "host2.k8s.segment"
    ]
}
```

После шаблонизации при реконфигурации Jenkins job получится итоговый файл вида:

```json

{
    "datacenters": {
        "host1.k8s.segment":  {
  "openshiftSATokenCred": "{% if fpConfig.openshiftProjects is defined and fpConfig.openshiftProjects['host1.k8s.segment'] is defined %}{% if fpConfig.openshiftProjects['host1.k8s.segment'].openshiftSATokenCred is defined %}{{ fpConfig.openshiftProjects['host1.k8s.segment'].openshiftSATokenCred }}{% elif  fpConfig.openshiftProjects['host1.k8s.segment'].jenSecmanCredId is defined and fpConfig.openshiftProjects['host1.k8s.segment'].jenSecmanPath is defined %}{{ 'hashicorp:'+fpConfig.openshiftProjects['host1.k8s.segment'].jenSecmanCredId+':'+fpConfig.openshiftProjects['host1.k8s.segment'].jenSecmanPath }}{% else %} 'hashicorp' {% endif %}{% else %} '' {% endif %}",
  "openshiftProjectName": "{% if fpConfig.openshiftProjects is defined and fpConfig.openshiftProjects['host1.k8s.segment'] is defined %}{% if fpConfig.openshiftProjects['host1.k8s.segment'].name is defined %}{{ fpConfig.openshiftProjects['host1.k8s.segment'].name }}{% else %} '' {% endif %}{% else %} '' {% endif %}",
  "openshiftGeoDomain": "{% if fpConfig.openshiftProjects is defined and fpConfig.openshiftProjects['host1.k8s.segment'] is defined %}{% if fpConfig.openshiftProjects['host1.k8s.segment'].openshiftGeoDomain is defined %}{{ fpConfig.openshiftProjects['host1.k8s.segment'].openshiftGeoDomain }}{% else %} '' {% endif %}{% else %} '' {% endif %}"
 },
         "host2.k8s.segment":  {
  "openshiftSATokenCred": "{% if fpConfig.openshiftProjects is defined and fpConfig.openshiftProjects['host2.k8s.segment'] is defined %}{% if fpConfig.openshiftProjects['host2.k8s.segment'].openshiftSATokenCred is defined %}{{ fpConfig.openshiftProjects['host2.k8s.segment'].openshiftSATokenCred }}{% elif  fpConfig.openshiftProjects['host2.k8s.segment'].jenSecmanCredId is defined and fpConfig.openshiftProjects['host2.k8s.segment'].jenSecmanPath is defined %}{{ 'hashicorp:'+fpConfig.openshiftProjects['host2.k8s.segment'].jenSecmanCredId+':'+fpConfig.openshiftProjects['host2.k8s.segment'].jenSecmanPath }}{% else %} 'hashicorp' {% endif %}{% else %} '' {% endif %}",
  "openshiftProjectName": "{% if fpConfig.openshiftProjects is defined and fpConfig.openshiftProjects['host2.k8s.segment'] is defined %}{% if fpConfig.openshiftProjects['host2.k8s.segment'].name is defined %}{{ fpConfig.openshiftProjects['host2.k8s.segment'].name }}{% else %} '' {% endif %}{% else %} '' {% endif %}",
  "openshiftGeoDomain": "{% if fpConfig.openshiftProjects is defined and fpConfig.openshiftProjects['host2.k8s.segment'] is defined %}{% if fpConfig.openshiftProjects['host2.k8s.segment'].openshiftGeoDomain is defined %}{{ fpConfig.openshiftProjects['host2.k8s.segment'].openshiftGeoDomain }}{% else %} '' {% endif %}{% else %} '' {% endif %}"
        }
    }
}
```

Шаблонизированный таким способом файл будет загружен в репозиторий **common** соответствующей директории
в виде файла **multiClusters.json** на этапе реконфигурации Deploy job. В случае необходимости внесения правок
в **multiClusters.json** их следует производить через шаблон **multiclusters_template.j2**, либо через изменение
значений параметров, которые используются в плейсхолдерах, и последующей реконфигурацией для перегенерации файла.

Во избежание перезаписи содержимого файла при миграции конфигураций из дистрибутива **common**,
файл **multiClusters.json** необходимо удалить из дистрибутива при переходе на схему с шаблоном **multiclusters_template.j2**.
