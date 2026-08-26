# Развертывание компонента AutoInstaller (AENG)

## Назначение

В документе представлены варианты развертывания компонента AutoInstaller (AENG).

## Диаграмма развертывания

### Вариант развертывания без HashiCorp Vault

```{uml}
@startuml

title AENG

package "Bitbucket" {
agent "Git-репозиторий с Jenkins библиотекой" as A
agent "Git-репозиторий с файлами сценариев AENG" as B
}
agent "Jenkins job" as J
node "Nexus дистрибутив" as N

A --> J: SSH, загрузка
B --> J: SSH, загрузка
J --> N: HTTPS, загрузка

@enduml
```

### Вариант развертывания с HashiCorp Vault

```{uml}
@startuml

title AENG

package "Bitbucket" {
agent "Git-репозиторий с Jenkins библиотекой" as A
agent "Git-репозиторий с файлами сценариев AENG" as B
}
agent "Jenkins job" as J
node "Nexus дистрибутив" as N
agent "HashiCorp Vault" as H

A --> J: SSH, загрузка
B --> J: SSH, загрузка
J --> N: HTTPS, загрузка
J --> H: SSH

@enduml
```
