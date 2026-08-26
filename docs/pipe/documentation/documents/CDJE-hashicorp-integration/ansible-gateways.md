# Доступ к сертификатам шлюза в Ansible

В сценариях (playbooks) VM_* Deploy job и ELK job можно получить доступ к сертификатам шлюза.
Для этого используются секреты, описанные в файле `passwords_vault.conf` репозитория common:

```jinja
{% set namespace_id = lookup('custom_vars', 'global.hashicorp.opsPathCommon').split('/')[1] %}
{% set credId = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
{% set opsPathCommon = lookup('custom_vars', 'global.hashicorp.opsPathCommon') %}
{% set credId_infra = lookup('custom_vars','global.hashicorp.infraHashiCorpCred') %}

# Формирование параметров сетрификата
{% set data = {
'common_name': "sample1.dot.solution.sbt",
'email': "Nigmatulin.Y.A@sbertech.ru",
'format': "pem",
'private_key_format': "pem",
'alt_names': "dot.solution.sbt"
}
%}

## Запрос в HashiCorp
{% set gatewayClient = lookup('community.hashi_vault.vault_write','PKI/fetch/role-ga-secman-run4c-deploy', namespace=namespace_id,token=lookup('vars', credId_infra),data=data).data  %}
# Обработка запроса и запись значения в параметры компонента Deploy tools (CDJE)
gateway_client_cer="{{ gatewayClient['certificate'] | b64encode  }}"
gateway_client_key="{{ gatewayClient['private_key'] | b64encode }}"
gateway_client_keystore="{{ gatewayClient['ca_chain'] | b64encode }}"
```

## Доступ к файлам сертификата

Доступ к файлам сертификата осуществляется с помощью переменных, соответствующих их названию с добавлением индекса `'_path'`. 
Пример использования в Ansible:

```yaml
- debug:
    msg: "{{ lookup('env','gatewayClientCer_path') }} {{ lookup('env','gatewayClientKey_path') }} {{ lookup('env','gatewayClientKeystore_path') }}"
```

Данный подход является устаревшим. 
Для обращения к сертификатам необходимо воспользоваться `AllowedSecrets`. 

## Пример использования `AllowedSecrets` в модулях (точках расширения)

В environment.json в аннотации модуля задается блок `AllowedSecrets`:

```json 
 {
  "EXT_POINT": {
    "enable": true,
    "visible": true,
    "description": "Проверка содержимого секретов для работы с multi-root CA",
    "allowedSecrets": [
      "gateway_client_key",
      "gateway_client_keystore",
      "gateway_client_cer",
      "maven_username",
      "maven_password"
    ],
    "extend": {
      "instead": [
        "START_DEPLOY"
      ]
    },
    "withJobs": [
      "deploy"
    ],
    "failJobOnError": true,
    "timeout": 30,
    "whenSelected": [],
    "run": {
      "ansible": {
        "role": "{{common_scripts_dir}}/command",
        "parameters": {
          "command_list": [
            "echo $gateway_client_key > {{ pwd }}/key.pem",
            "echo $gateway_client_keystore > {{ pwd }}/ca.pem",
            "echo $gateway_client_cer > {{ pwd }}/cert.pem",
            "...скрипт или команда..."
            "rm -Rf {{ pwd }}/ca.pem",
            "rm -Rf {{ pwd }}/key.pem",
            "rm -Rf {{ pwd }}/cert.pem"
          ]
        }
      }
    }
  }
}
```
