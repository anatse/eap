# Использование инструментов шаблонизации для конфигурационных файлов 

## Ссылка на параметры и источники параметров

Формат ссылки зависит от источника параметров:
1. Параметры вида `test.test2-test3`, содержащие знак `-`, необходимо **всегда** оборачивать в `lookup('custom_vars','test.test2-test3')`, поскольку Ansible воспринимает `-` как математический минус.
2. Большинство шаблонов можно отладить по ссылке — https://ansible.sivel.net/test/. Необходимо помнить, что `custom_vars` нужно заменить на `vars`, поскольку онлайн-отладчик не поддерживает самописные конфигурации от развертывания.
3. Для **Sidecar** с конфигурацией `{%mdc` необходимо экранировать начало Jinja-тега следующим образом `(unknown tag mdc): {%mdc → {{'{'+'%'}}mdc`.
4. На параметры из YAML-файлов необходимо ссылаться через `{{ param_from_yaml }}`, а на параметры из CONF-файлов через `{{ lookup('custom_vars', 'param_from_conf') }}` — подробнее  об этом в таблице ниже.
5. При использовании конфигураций HashiCorp, HashiCorp-плейсхолдеры конфликтуют с
   Ansible-плейсхолдерами, в результате чего необходимо их экранировать согласно [инструкции](../CDJE-deployment/CDJE-deploy-to-k8s/frontend.md):  
   до шаблонизации:

   ```
   vault.hashicorp.com/agent-inject-template-{{cert_name}}.key: |
   {% raw %}{{- with secret {% endraw %} "{{ global.ufs.secret.root.path }}{{ <fp_name>.ose.deployment.secret.path }}{{ <fp_name>.ose.deployment.secret.cert.geo_cert_name}}"}}
   {% raw %}{{base64Decode (index .Data "tls.crt") }}{{ end }}{% endraw %}
   ```
    после шаблонизации:

   ```
   vault.hashicorp.com/agent-inject-template-tls.key: |
   {{- with secret "CIXXXXXXXX_CXXXXXXXXX/A/IFT/OSH/XXXXX/KV/os_project_name/egressgateway-certs.ver201" }}
   {{ base64Decode (index .Data "tls.key") }} {{ end }}
   ```

### Источники параметров и способы ссылки на них для файлов дистрибутива сервиса

| Что параметризируется | Источник параметров (чем параметризируется) | Пример ссылки на параметры из источника |
| --- | --- | --- |
| 1.&nbsp;**<репозиторий настроек сервиса на среде>/** <br> &nbsp;&nbsp; ◦&nbsp;`conf/config/parameters/*.conf` <br><br> 2.&nbsp;**<дистрибутив сервиса>/** <br> &nbsp;&nbsp; ◦&nbsp;`package/conf/k8s/base/**/*.yaml` <br> &nbsp;&nbsp; ◦&nbsp;`package/conf/openshift/**/*.yaml` <br><br> &nbsp;&nbsp; ◦&nbsp;`package/conf/distrib.yml` | 1.&nbsp;`<репозиторий глобальных настроек среды (common)>/` <br> &nbsp;&nbsp; ◦&nbsp;`installer/system/efs/config/parameters/_global*` <br> &nbsp;&nbsp; ◦&nbsp;`installer/system/efs/config/parameters/_extra.conf` <br> &nbsp;&nbsp; ◦&nbsp;`parameters/_global*` <br> &nbsp;&nbsp; ◦&nbsp;`parameters/_extra.conf` <br><br> 2.&nbsp;`<репозиторий настроек сервиса на среде>/` <br> &nbsp;&nbsp; ◦&nbsp;`conf/config/parameters/*.conf` | Ссылка на значение: `{{ lookup('custom_vars','my.param.pampam') }}` <br><br> Вариант со значением по умолчанию: `{{ lookup('custom_vars','my.param.pampam',default='my-def-val') }}` <br><br> Вариант, когда значением по умолчанию выступает другая переменная: `{{ lookup('custom_vars','my.param.pampam',default=lookup('custom_vars','another.param')) }}` <br><br> Вариант смешанных значений в `default`: `lookup('custom_vars','my.param.pampam',default='startManager.' + lookup('custom_vars','another.param')+'.host') }}` |
|       | 1.&nbsp;<репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp;`ansible/globalInventory` <br> &nbsp;&nbsp; ◦&nbsp;`hosts/globalInventory` <br><br> 2.&nbsp;<репозиторий настроек сервиса на среде>/ <br> &nbsp;&nbsp; ◦&nbsp;`**/nginx_upstreams_inventory` <br> &nbsp;&nbsp; ◦&nbsp;`**/inventory` | Пример получения списка хостов группы: `{{ groups['some_group'] }} ` <br><br> Получение переменной `ansible_host` из первого хоста группы `your_host_group`: `{{ hostvars['your_host_group'][0].ansible_host }}` <br><br> `**` Получение всех IP адресов группы  
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp;***environment.json*** | `{{ configEnv.param }}` |
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp;***subsystems.json***  | `{{ fpConfig.param }}` <br><br> **⚠️ `Важно!`** <br>При ссылке на поле `app_name` необходимо использовать следующую конструкцию: `{{ fpConfig.app_name_dublicated }}` |
|       | 1.&nbsp;<репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp;`ansible/common.conf.yml` <br> &nbsp;&nbsp; ◦&nbsp;`parameters/common.conf.yml` <br> &nbsp;&nbsp; ◦&nbsp;`ansible/kafka/kafka_common.conf.yml` <br><br> 2.&nbsp;<репозиторий настроек сервиса на среде>/ <br> &nbsp;&nbsp; ◦&nbsp;`conf/custom_property.conf.yml` <br> &nbsp;&nbsp; ◦&nbsp;`conf/custom_property.yml` <br><br> 3.&nbsp;<дистрибутив сервиса>/ <br> &nbsp;&nbsp; ◦&nbsp;`package/conf/distrib.yml` | Если есть параметр в YAML-файле вида `test.stand.name: "some_name"`, то обращаться к нему необходимо через `lookup('custom_vars', 'test.stand.name')` <br> Если параметр "не плоский", то есть имеем конфигурацию вида: <br> &nbsp; `global:` <br> &nbsp; &nbsp; &nbsp; `stand:` <br> &nbsp; &nbsp; &nbsp; &nbsp; &nbsp; &nbsp; `name: "some_name"` <br> то обращаться к нему следует через `{{ global.stand.name }}` |
|       | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp;***multiClusters.json*** | `{{ lookup('custom_vars','global.multiClusters.<param>') }}`

`**` Получение всех IP адресов группы: `"{{ groups['your_host_group'] | map('extract', hostvars, ['ansible_host']) | join(',') }}"`

### Источники параметров и способы ссылки на них для файлов средоспецифичных параметров в репозиториях среды

| Что параметризируется | Источник параметров (чем параметризируется) | Пример ссылки на параметры из источника |
| --- | --- | --- |
| 1.&nbsp;**<репозиторий глобальных настроек среды (common)>/** <br> &nbsp;&nbsp; ◦&nbsp;`installer/system/efs/config/parameters/_global*`  <br> &nbsp;&nbsp; ◦&nbsp;`installer/system/efs/config/parameters/_extra.conf` <br> &nbsp;&nbsp; ◦&nbsp;`subsystems.json` <br> &nbsp;&nbsp; ◦&nbsp;`environment.json` <br> &nbsp;&nbsp; ◦&nbsp;`multiClusters.json` | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp; `installer/system/efs/config/parameters/_global*`  <br> &nbsp;&nbsp; ◦&nbsp;`installer/system/efs/config/parameters/_extra.conf` | `{{ lookup('custom_vars','my.param.pampam') }}`
|     | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp; `ansible/globalInventory` | Пример получения списка хостов группы: <br> &nbsp;&nbsp; `{{ groups['some_group'] }}` <br> Получение переменной  `ansible_host` из первого хоста группы `your_host_group`: <br> &nbsp;&nbsp; `{{ hostvars['your_host_group'][0].ansible_host }}`
|     | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp; `environment.json` | `{{ configEnv.param }}`
|     | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp; `subsystems.json` | `{{ fpConfig.param }}`
|     | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp; `ansible/common.conf.yml` <br> &nbsp;&nbsp; ◦&nbsp; `ansible/kafka/kafka_common.conf.yml` | `{{ lookup('custom_vars',my.param.pampam) }}`
|     | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp;&nbsp; ◦&nbsp; `multiClusters.json` | `{{ lookup('custom_vars','global.multiClusters.<param>') }}`

## Сравнения в логических операторах

Параметры из *.conf файлов (_example.conf_) шаблонизатор считывает как строки (`java properties` формат). В операторах сравнения необходимо самостоятельно конвертировать строковое значение в нужный тип через соответствующие **ansible** фильтры (такие, как `" | bool" и " | int"`), например:

+ Проверка выставлена ли переменная в `true` или нет:

    ```jinja
    {% if lookup('custom_vars', 'param', default='false') | bool == true %}
    // содержание если параметр в true
    {% endif %}
     
    {% if lookup('custom_vars', 'param', default='true') | bool == false %}
    // содержание если параметр в false
    {% endif %}
    ```
+ Проверка наличия переменной:

    ```jinja
    {% if lookup('custom_vars', 'param', default="param_is_not_defined") != "param_is_not_defined" %}
    // содержание если параметр определен
    {% endif %}
    ```
+ Сравнение параметра с числом:

    ```jinja
    {% if lookup('custom_vars', 'param', default=0) | int == 10 %}
    //
    {% endif %}
    ```

***

## Шаблонизация списка сценариев по умолчанию для приложения

Списки могут быть параметризованы с использованием фильтра приложений `app_name`.
Фильтр формируется из параметра приложения `app_name` в файле `subsystems.json`.

Для шаблонизации списков нужно определить их как `jinja2` шаблон, например:

```yaml
"playbooks_default":
      "default": |
        {%- set playbooks_default = [] -%}
        {%- if 'app1' in app_name -%}
          {%- set playbooks_default = playbooks_default + ['NGINX_DEPLOY'] -%}
        {% elif 'app2' in app_name %}
          {%- set playbooks_default = playbooks_default + ['DB_UPDATE'] -%}
        {%- endif -%}
        {{- playbooks_default -}}
      "marker": |
        {%- set playbooks_default = [] -%}
        {%- if 'app1' in app_name -%}
          {%- set playbooks_default = playbooks_default + ['NGINX_DEPLOY'] -%}
        {% elif 'app2' in app_name %}
          {%- set playbooks_default = playbooks_default + ['DB_UPDATE'] -%}
        {%- endif -%}
        {{- playbooks_default -}}
```
