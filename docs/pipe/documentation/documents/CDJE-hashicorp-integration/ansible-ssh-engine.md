# Использование SSH-engine в Ansible

Начиная с версии 1.7.1 доступно использование SSH-engine для аутентификации на удаленных хостах по SSH.

## Пререквизиты

Необходимо произвести настройку удаленного хоста:
- скопировать публичный ключ SSH-engine на хост;
- в конфигурации SSHD добавить параметр `"TrustedUserCAKeys <путь/к/файлу>"` с указанием на ранее скопированный файл;
- перезапустить сервис SSHD.

Для автоматизированной настройки следует использовать RLM-сценарии.

## Настройка environment.json

В секции `pipeline_vault.conf` нужно настроить секреты, содержащие SSH-ключи, на использование SSH-engine, в формате jinja2:

Пример использования KV-хранилища:

```jinja
{% set namespace_id = lookup('custom_vars', 'global.hashicorp.opsPathCommon').split('/')[1] %}
{% set credId = lookup('custom_vars','global.hashicorp.opsHashiCorpCred') %}
{% set opsPathCommon = lookup('custom_vars', 'global.hashicorp.opsPathCommon') %}
#Обращение к hashicorp серверу 
{% set secmanGatewayClientCer = lookup('community.hashi_vault.hashi_vault', opsPathCommon  + 'gateway_client_cer',namespace='', token=lookup('vars',credId)) %}
# Обработка ответа и формирования переменных ssh ключа wfadmin_ssh_cred.  
wfadmin_ssh_cred_key_base64={{ secmanGatewayClientCer['secretKeyBase64'] | b64decode | b64encode }}
# Если есть passphrase, то создаем переменную
wfadmin_ssh_cred_key_passphrase={{ secmanGatewayClientCer['secretKeyPassphrase'] | default('') }}
```

Пример использования SSH secrets engine (Signed SSH certificates) хранилища:

```jinja
# Генерация ssh ключа 
{{ lookup('pipe', 'ssh-keygen -t rsa -b 4096 -N "" -f /tmp/id_rsa_syngx && echo "\033[32m [INFO] RSA-ключи сгенерированы \033[0m" > /dev/stderr') }}
# Вычитывание закрытого и открытого ключа ssh 
{% set ssh_public_key = lookup('pipe', 'cat /tmp/id_rsa_syngx.pub | tr -d "\n"') %}
{% set private_key = lookup('pipe', 'cat /tmp/id_rsa_syngx | base64 -w 0') %}

{% set namespace_id = lookup('custom_vars', 'global.hashicorp.opsPathCommon').split('/')[1] %}
# Путь до SSH-engine 
{% set opsPathCommonPKIAS = '*******/SSH/<role>/sign/default' %} # данный путь лучше объявлять в файле _global.hashicorp.conf {% set opsPathCommonPKIAS = lookup('custom_vars', 'global.hashicorp.opsPathCommonPKIAS', default='') %}
# Вычитывание глобала, содержащего ссылку на Jenkins Cred Id с role от secman
{% set credId = lookup('custom_vars', 'global.hashicorp.opsHashiCorpCred') %}

# Формирование тела запроса для Signed SSH certificates 
# передача публичной части ssh ключа из переменной ssh_public_key в запрос
{% set data = {
'public_key': ssh_public_key
} %}

#Обращение к hashicorp серверу 
{% set wfadmin_ssh_cred_Signed = lookup('community.hashi_vault.vault_write',opsPathCommonPKIAS,token=lookup('custom_vars',credId),namespace=namespace_id, data=data).data %}
# Обработка ответа и формирования переменных ssh ключа wfadmin_ssh_cred.  
wfadmin_ssh_cred_public_Key_base64={{ wfadmin_ssh_cred_Signed ['signed_key'] | b64encode }}
wfadmin_ssh_cred_key_base64={{ private_key }}
wfadmin_ssh_cred_passphrase=''
wfadmin_ssh_cred_username=wfadmin
```

В inventory Ansible можно задать параметры подключения к хосту через `ansible_ssh_private_key_file`, передав указатель
на переменную `wfadmin_ssh_cred` из файла pipeline_vault.conf:

```ini
wf_arch_1 dns_name='<your_domain>' ansible_host='<your_ip>' ansible_user='wfadmin' ansible_ssh_private_key_file="{{ wfadmin_ssh_cred }}"
```
