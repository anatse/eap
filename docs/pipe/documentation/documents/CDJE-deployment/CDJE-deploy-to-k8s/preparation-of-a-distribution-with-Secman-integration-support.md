# Подготовка дистрибутива с поддержкой интеграции HashiCorp

Начиная с релиза платформы 4.1.11 все секреты должны храниться в HashiCorp, в дистрибутиве манифестов типа Secret быть
не должно. Особенности подготовки дистрибутива следующие.

## Заполнение distrib.yml

В distrib.yml нужно:

+ заполнить строковый параметр `schemasVersion`, указав в нем полный релиз платформы (мажорную и минорную часть) в формате
  **r4.1.11**;
+ значение параметра `pipeline-extras: deploy-common-secret`s установить в `false`;
+ исключить секции `secrets` и `istio-secrets` или сделать их пустыми.

```yaml
schemasVersion: r4.1.11

pipeline-extras:
deploy-common-secrets: false
```

## Удаление из дистрибутива файлов secrets.yaml

> Здесь и далее в примерах с путями и именами файлов подразумевается новая структура каталогов (с overrides)
с использованием базового каталога. При использовании overrides `package/conf/k8s/base` следует заменить
на `package/conf/k8s/overrides/<override_name>`, а при использовании устаревшей структуры без overrides — на
`package/conf/openshift`.

В каталогах `package/conf/k8s/base/secrets` и `package/conf/k8s/base/istio/secrets` не должно быть файлов **secrets.yaml** с
манифестами типа **Secret**. Вместо них должны быть файлы **externalSecrets.yaml**, содержащие манифесты **ExternalSecrets**.

## Добавление в дистрибутив манифестов SecretStore и ExternalSecret

Манифесты SecretStore должны содержаться в файле **package/conf/k8s/base/common/secretStores.yaml**.

ExternalSecret для приложения —
в файле **package/conf/k8s/base/secrets/externalSecrets.yaml**.

ExternalSecret для Istio — в файле
**package/conf/openshift/istio/secrets/externalSecrets.yaml**.
