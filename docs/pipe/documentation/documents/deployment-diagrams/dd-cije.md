# Развертывание компонента Build tools (CIJE)

## Назначение

В документе представлен вариант развертывания компонента Build tools (CIJE).

## Диаграмма развертывания

```{uml}
@startuml

left to right direction

node "Jenkins" {
component "Jenkins job"
}

node "Bitbucket" {
component "Git-репозиторий библиотек"
}

Jenkins --> Bitbucket: SSH


node "Nexus CI" as CI {
}

Jenkins --> CI: HTTPS


node "Nexus CD" as CD

Jenkins --> CD: HTTPS

@enduml
```
