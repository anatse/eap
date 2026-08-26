# Поддержка интеграции с HashiCorp для файловых хранилищ секретов (JKS, PKCS, и т.п.)

В данной инструкции приведены примеры конфигурационных файлов для работы с **HashiCorp**.
Рассмотрим два варианта конфигурации:
+ Обработка секретов хранилища в файле ssl.conf;  
+ Обработка секретов, хранящихся в HashiCorp Vault в целевых файлах pipeline_vault.conf и т.д.

## Обработка секретов хранилища в файле ssl.conf 

### Конфигурация без интеграции с HashiCorp Vault

В конфигурации без интеграции с HashiCorp Vault, чтобы передать JKS или PKCS12 хранилище сертификатов в механику, администратор формировал хранилище и хранил его в репозитории common.
Пример блока с хранилищами: 
![img4](./resources/HashiCorp_3rd_stage.png)

При этом в файле *ssl.conf* указывался путь к хранилищу: 

```properties
ssl.ose.istio.keyStore.egress.KeyStoreFromFile=ansible/files/ssl/NGINX.jks
```

### Конфигурация c интеграции с HashiCorp Vault

Для получения хранилища из HashiCorp используется jinja2.

Также необходимо получить секрет, сформировать файл и создать параметр:

```jinja
# Формирование дополнительных переменных для удобства 
{% set cred_id = lookup('vars','global.hashicorp.infraHashiCorpCred') %}
{% set namespace_id= lookup('custom_vars','global.hashicorp.opsHashiCorpNamespaceKV_1') %}
# Обращение в HashiCorp 
{% set content = lookup('community.hashi_vault.hashi_vault', lookup('vars', 'global.hashicorp.opsPathCommonKV_1') + 'KAFKA.jks',namespace=namespace_id, token=lookup('vars', cred_id)).secretFileBase64 | b64decode | b64encode %}
# Формирование файла в workspace 
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d > ansible/files/ssl/KAFKA.jks') }}
# Создание параметра
ssl.jdbc.TrustStoreFromFile=ansible/files/ssl/KAFKA.jks
```

:::{attention}
Путь к хранилищу, как в примере *ansible/files/ssl/*, рекомендуется уточнить в документации механики, так как некоторые способы развертывания, например развертывание на WAS, могут не поддерживать данный путь в workspace.
:::

#### Пример заполнения файла _**ssl.conf:**_ для Kubernetes (OpenShift)

Конфигурация без интеграции с HashiCorp Vault:

```properties
##########################
#     Параметры Istio
##########################
#...
ssl.ose.istio.keyStore.ingress.CertAlias=fehlosemmv
ssl.ose.istio.keyStore.ingress.KeyStoreFromFile=ansible/files/ssl/HTTPS_jks
ssl.ose.istio.keyStore.egress.CertAlias=cfehlosemmv
ssl.ose.istio.keyStore.egress.KeyStoreFromFile=ansible/files/ssl/NGINX_jks
#...
```

Конфигурация c интеграцией с HashiCorp Vault:

```jinja
##########################
#     Параметры Istio
##########################
#...
# Формирование дополнительных переменных для удобства 
{% set cred_id = lookup('vars','global.hashicorp.infraHashiCorpCred') %}
{% set namespace_id= lookup('custom_vars','global.hashicorp.opsHashiCorpNamespaceKV_1') %} 

# Обращение в HashiCorp 
{% set content = lookup('community.hashi_vault.hashi_vault', lookup('vars', 'global.hashicorp.opsPathCommonKV_1') + 'HTTPS_jks',namespace=namespace_id, token=lookup('vars', cred_id)).secretFileBase64 | b64decode | b64encode %}
# Формирование файла в workspace 
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d > ansible/files/ssl/HTTPS_jks') }}

ssl.ose.istio.keyStore.ingress.CertAlias=fehlosemmv
ssl.ose.istio.keyStore.ingress.KeyStoreFromFile=ansible/files/ssl/HTTPS_jks

# Обращение в HashiCorp 
{% set content = lookup('community.hashi_vault.hashi_vault', lookup('vars', 'global.hashicorp.opsPathCommonKV_1') + 'NGINX_jks',namespace=namespace_id, token=lookup('vars', cred_id)).secretFileBase64 | b64decode | b64encode %}
# Формирование файла в workspace 
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d > ansible/files/ssl/NGINX_jks') }}

ssl.ose.istio.keyStore.egress.CertAlias=cfehlosemmv
ssl.ose.istio.keyStore.egress.KeyStoreFromFile=ansible/files/ssl/NGINX_jks
#...
```

#### Пример заполнения файла _**ssl.conf:**_ для WebSphere

Конфигурация без интеграции с HashiCorp Vault:  

```properties
# Откуда копируется
ssl.copy.7.srcdir=ansible/files/ssl/HTTPS_p12

##########################
# Куда копируется
# ${installRoot} – путь до Websphere, включая профиль, например D://IBM//WebSphere//AppServer7//profiles//AppSrv01
# Вместо имени ячейки указать ${cellName} и вместо имени узла необходимо указать ${nodeName}, значения автоматически будут подставлены
# Если указать просто директорию, то будет создан/обновлен файл с именем, указанным в srcdir

ssl.copy.7.dstdir=${installRoot}/config/cells/${cellName}/nodes/${nodeName}/HTTPS.p12  
##########################
```

Конфигурация c интеграцией с HashiCorp Vault:

```jinja
{% set cred_id = lookup('vars','global.hashicorp.infraHashiCorpCred') %}
{% set namespace_id= lookup('custom_vars','global.hashicorp.opsHashiCorpNamespaceKV_1') %} 

# Обращение в HashiCorp 
{% set content = lookup('community.hashi_vault.hashi_vault', lookup('vars', 'global.hashicorp.opsPathCommonKV_1') + 'HTTPS_p12',namespace=namespace_id, token=lookup('vars', cred_id)).secretFileBase64 | b64decode | b64encode %}
# Формирование файла в workspace 
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d > ansible/files/ssl/HTTPS_p12') }}

# Откуда копируется
ssl.copy.7.srcdir=ansible/files/ssl/HTTPS_p12

##########################
# Куда копируется
# ${installRoot} – путь до Websphere, включая профиль, например D://IBM//WebSphere//AppServer7//profiles//AppSrv01
# Вместо имени ячейки указать ${cellName} и вместо имени узла необходимо указать ${nodeName}, значения автоматически будут подставлены.
# Если указать просто директорию, то создастся/обновится файл с именем, указанным в srcdir

ssl.copy.7.dstdir=${installRoot}/config/cells/${cellName}/nodes/${nodeName}/HTTPS.p12  
##########################
```

#### Пример заполнения файла _**elk-properties.conf:**_ для Elasticsearch

Конфигурация без интеграции с HashiCorp Vault:

```properties
elk.common.path.cert=/ansible/files/ssl
elk.cert=ansible/files/ssl/ELK.p12
elk.cert.path=/etc/elasticsearch/certs_new/pipeline
```

Конфигурация c интеграцией с HashiCorp Vault:

```jinja
{% set cred_id = lookup('vars','global.hashicorp.infraHashiCorpCred') %}
{% set namespace_id= lookup('custom_vars','global.hashicorp.opsHashiCorpNamespaceKV_1') %} 

# Обращение в HashiCorp 
{% set content = lookup('community.hashi_vault.hashi_vault', lookup('vars', 'global.hashicorp.opsPathCommonKV_1') + 'ELK_p12',namespace=namespace_id, token=lookup('vars', cred_id)).secretFileBase64 | b64decode | b64encode %}
# Формирование файла в workspace 
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d > ansible/files/ssl/ELK_p12') }}

elk.common.path.cert=/ansible/files/ssl
elk.cert=ansible/files/ssl/ELK_p12
elk.cert.path=/etc/elasticsearch/certs_new/pipeline
```

## Включение функции чтения файлов секретов развертывания из HashiCorp Vault

+ Включение функции чтения файлов глобально для всего стенда осуществляется путем добавления в файл _**environment.json**_ параметров:

    ```json
    "_default": {
     /* ... */
      "useSecretManagerForPipelineCreds": "fail", // опциональный параметр по умолчанию fail, текущий параметр можно переиспользовать в ssl.conf  
      "useSecretManagerForSecretFiles": "fail", // опциональный параметр поумолчанию fail, текущий параметр можно переиспользовать в ssl.conf 
    /* ... */
    }
    ```

+ Включение функции индивидуально для конкретного компонента (приложения) через изменение в файле _**subsystems.json**_:

    ```json
    "COMPONENT": {
     /* ... */
        "useSecretManagerForPipelineCreds": "fail",
        "useSecretManagerForSecretFiles": "fail",
     /* ... */
    }
    ```

## Использование PKI Engine

Пример заполнения _**ssl.conf**_ :

```jinja
{% set data = {
 'common_name': "имя CN",
 'email': "email ",
 'format': "jks",
 "private_key_format": "jks",
 "passphrase": lookup('vars','nginx_certs_pass'), // ссылка на пароль из файла _passwords.conf (или hashicorp_passwords.conf ) 
  "alt_names": "<альтеративный FQDN>"
 } %}

{% set cred_id = lookup('vars','global.hashicorp.opsHashiCorpCred') %}
{% set content = lookup('community.hashi_vault.vault_write', 'MyNamespace/fetch/role-ga-secman-deploy', namespace='MyNamespace',token=lookup('vars', cred_id), data=data).data['certificate']  %}
// вызов lookup('pipe'), необходимо сохранить в таком формате файл HTTPS.jks, будет сформирован в ${WORKSPACE}/HTTPS.jks 
// пайплайн переместит HTTPS.jks и обновит запись в ssl.conf 
{{ lookup('pipe', 'echo ' + content  + ' | base64 -d > HTTPS.jks') }}
nginx_certs_test=HTTPS.jks
# определение хранилища
ssl.ose.istio.keyStore.ingress.KeyStoreFromFile=HTTPS.jks
```
