# Настройка экранирования

Доработка программного компонента позволила добавить возможность экранирования любых плейсхолдеров, 
используя стандартные конструкции движка шаблонизации "из коробки", такие как:
+ `{%raw%} {%endraw%}`;
+ `{{'{{ }}'}}, {{ '{{' {{ }} '}}' }}` (подробнее можно прочитать в инструкции по [Jinja Escaping](https://jinja.palletsprojects.com/en/3.1.x/templates/#escaping)).

:::{note}
Экранирование не ограничивает механизм шаблонизации HashiCorp, описанный в данной [инструкции](https://github.com/hashicorp/consul-template/blob/v0.28.1/docs/templating-language.md). Таким образом, все описанные конструкции будут работать.
:::

**`Пример:`**

1. До шаблонизации:
    ```
    vault.hashicorp.com/agent-inject-template-{{cert_name}}.key: |
    {{'{{- with secret '}} "{{ global.ufs.secret.root.path }}{{ <fp_name>.ose.deployment.secret.path }}{{ <fp_name>.ose.deployment.secret.cert.geo_cert_name}}"}}
    {{'{{base64Decode (index .Data "tls.crt") }}{{ end }}'}}
    ```
2. После шаблонизации:
    ```
    vault.hashicorp.com/agent-inject-template-tls.key: |
    {{- with secret "CIXXXXXXXX_CXXXXXXXXX/A/IFT/OSH/XXXXX/KV/os_project_name/egressgateway-certs.ver201" }}
    {{ base64Decode (index .Data "tls.key") }} {{ end }}
    ```

Проверка раскрытия переменных по регулярному выражению осуществляется в режиме `warning` и выводится в лог-файле Jenkins job на случай необходимости поиска неосознанных ошибок экранирования. Job падает только при наличии нераскрытых переменных с точки зрения шаблонизатора.

## Настройка с использованием точки расширения

Для настройки более строгой проверки раскрытия переменных необходимо подключить точку расширения **OSE_RESOURCES_CHECK** в файле настроек **_environment.json_**:

```json
"pipeline_extensions": {
  "OSE_RESOURCES_CHECK": {
    "enable": true,
    "description": "Проверки достаточности ресурсов K8S/Openshift",
    "extend": {
      "after":["FP_CONF_CHECK", "DRY_RUN"]
    },
    "withJobs": ["deploy"],
    "failJobOnError": true, // поведение Jenkins job регулируется общей настройкой для kubePrecheck
    "timeout": 500,
    "whenSelected":[
      {
        "and":["ForceCheck"],
        "or":["OPENSHIFT_DEPLOY", "OPENSHIFT_INGRESS_EGRESS_DEPLOY", "OPENSHIFT_UPDATE_REPLICAS", "OPENSHIFT_UPDATE_ISTIO_REPLICAS"]
      },
      {
        "and":["FP_CONF_CHECK"],
        "or":["OPENSHIFT_DEPLOY", "OPENSHIFT_INGRESS_EGRESS_DEPLOY", "OPENSHIFT_UPDATE_REPLICAS", "OPENSHIFT_UPDATE_ISTIO_REPLICAS"]
      },
      {
        "and":["DRY_RUN"],
        "or":["OPENSHIFT_DEPLOY", "OPENSHIFT_INGRESS_EGRESS_DEPLOY", "OPENSHIFT_UPDATE_REPLICAS", "OPENSHIFT_UPDATE_ISTIO_REPLICAS"]
      }
    ],
    "action": {
      "load": {
        "file": "resourceCheckScript.groovy",
        "versionConfParameter": "pipelineExtensionVersion"
      }
    }
  },
```

Случайная ошибка экранирования в части **HashiCorp** будет выявлена шаблонизатором или проверкой в точке расширения.
